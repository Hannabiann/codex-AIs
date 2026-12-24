//! Parsed, bounded read-only SELECT subset. Never accepts an unparsed suffix.
use super::runtime::decimal::SqlNumber;
use super::sql_errors::Issue;
use super::host::{Column, Projection};
use std::sync::Arc;
#[path = "sql_search.rs"]
mod search;
pub(crate) use search::{FreeTextLinks, Search};
#[path = "sql_field_contains.rs"]
mod field_contains;
#[path = "sql_expression.rs"]
mod expression;
pub use expression::Expression;
pub(crate) use field_contains::list_context_error;

/// Check the KS context expression even when the area has no full-text fields.
pub(crate) fn validate_context(text: &str) -> Result<(), String> {
    field_contains::parse(text, None).map(|_| ())
}

// Bound only after the index operation. The statement owns the original
// SQL, including the whitespace and quoting needed by the diagnostic.
pub(crate) const CURSOR_NOT_TYPE: &str = "SQL comparison type mismatch for NOT";

pub(crate) fn context_stack_error() -> String {
    super::host::api_error(604, "")
}

pub const MAX_SQL_ROWS: usize = 1_000_000;
// The stock Word template opens a document with over ninety requested
// attributes in addition to the protocol's fixed metadata columns.
pub(super) const MAX_COLUMNS: usize = 1024;
pub const MAX_INDEX_CANDIDATES: usize = 8_000_000;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Comparison {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
impl Comparison {
    fn reversed(self) -> Self {
        match self {
            Self::Eq => Self::Eq,
            Self::Ne => Self::Ne,
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Gt => Self::Lt,
            Self::Ge => Self::Le,
        }
    }
    fn negated(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Lt => Self::Ge,
            Self::Le => Self::Gt,
            Self::Gt => Self::Le,
            Self::Ge => Self::Lt,
        }
    }

    pub fn accepts(self, c: std::cmp::Ordering) -> bool {
        match self {
            Self::Eq => c.is_eq(),
            Self::Ne => !c.is_eq(),
            Self::Lt => c.is_lt(),
            Self::Le => !c.is_gt(),
            Self::Gt => c.is_gt(),
            Self::Ge => !c.is_lt(),
        }
    }
}
pub fn numeric_cmp(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        (Ok(a), Ok(b)) if a.is_finite() && b.is_finite() => a.partial_cmp(&b),
        _ => Some(a.cmp(b)),
    }
}
/// Monotonic key for the numeric strings used by native type 3 fields.
/// Canonicalizing signed zero keeps equality consistent with numeric predicates.
pub fn numeric_sort_key(text: &str) -> Option<u64> {
    let mut number = text.trim().parse::<f64>().ok()?;
    if !number.is_finite() {
        return None;
    }
    if number == 0.0 {
        number = 0.0;
    }
    let bits = number.to_bits();
    Some(if bits >> 63 == 0 {
        bits ^ (1 << 63)
    } else {
        !bits
    })
}
/// Native KODEKS_DOCLIST number-string keys pad digit runs to ten places.
/// Longer runs keep their width, so a barcode is not ordered as an f64.
/// This does not change numeric predicates or persistent index writes.
pub(crate) fn list_number_key(text: &str) -> Vec<u8> {
    let mut out=String::new();let mut chars=text.chars().peekable();
    while let Some(c)=chars.next() {
        if c.is_ascii_digit() {
            let mut digits=c.to_string();
            while chars.peek().is_some_and(char::is_ascii_digit) {digits.push(chars.next().unwrap());}
            out.extend(std::iter::repeat_n('0',10usize.saturating_sub(digits.len())));
            out.push_str(&digits);
        } else {out.push(c);}
    }
    encoding_rs::WINDOWS_1251.encode(&out.to_lowercase()).0.into_owned()
}
fn canonical_date(s: &str, kind: u16) -> Result<String, String> {
    // K5 DATE literals are packed calendar components, not normalized dates.
    // The lexical YYYY-MM-DD shape is strict; 00/99 months and February 30
    // remain comparable values. Do not silently roll them into another day.
    let bytes = s.as_bytes();
    if bytes.len() < 10 || bytes[..10].iter().enumerate().any(|(i,c)|
        if i == 4 || i == 7 { *c != b'-' } else { !c.is_ascii_digit() })
        || kind == 1 && bytes.len() != 10 {
        return Err("SQL date syntax".into());
    }
    let normalized;
    let s = if kind == 12 {
        if bytes.len() < 19 || bytes[10] != b' ' || bytes[13] != b':' || bytes[16] != b':'
            || [11,12,14,15,17,18].iter().any(|i| !bytes[*i].is_ascii_digit())
            || bytes.len() > 19 && (bytes[19] != b'.' || bytes.len() == 20
                || bytes[20..].iter().any(|c| !c.is_ascii_digit())) {
            return Err("SQL date syntax".into());
        }
        let fraction = s.get(20..).unwrap_or("");
        let millis = format!("{fraction:0<3}");
        normalized = format!("{}.{}", &s[..19], &millis[..3]);
        normalized.as_str()
    } else { s };
    let parts = s
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "SQL date syntax")?;
    if !(parts.len() == 3 && kind == 1 || (6..=7).contains(&parts.len()) && kind == 12) {
        return Err("SQL date parts".into());
    }
    let (y, m, d) = (parts[0], parts[1], parts[2]);
    let max = match m {
        4 | 6 | 9 | 11 => 30,
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    if kind == 12 && (y > 32767 || d == 0 || d > max) {
        return Err("invalid SQL calendar date".into());
    }
    let date = format!("{y:04}-{m:02}-{d:02}");
    if kind == 1 {
        return Ok(date);
    }
    if parts[3] > 23 || parts[4] > 59 || parts[5] > 59 || parts.get(6).copied().unwrap_or(0) > 999 {
        return Err("invalid SQL time".into());
    }
    Ok(format!(
        "{date} {:02}:{:02}:{:02}.{:03}",
        parts[3],
        parts[4],
        parts[5],
        parts.get(6).copied().unwrap_or(0)
    ))
}
/// Keep the original literal type and byte offsets until statement binding.
/// Values in the bound query never borrow the SQL source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiteralType {
    Number,
    String,
    Date,
    Timestamp,
}

#[derive(Clone, Copy, Debug)]
pub struct Literal {
    pub kind: LiteralType,
    start: u16,
    end: u16,
    pub name_alias: bool,
}

impl Literal {
    pub(super) fn accepts(self, kind: u16) -> bool {
        matches!((self.kind, kind),
            (LiteralType::Number, 13) | (LiteralType::String, 2 | 3) |
            (LiteralType::Date, 1 | 12) | (LiteralType::Timestamp, 12))
    }

    pub(super) fn span(self) -> std::ops::Range<usize> {
        usize::from(self.start)..usize::from(self.end)
    }
}

#[derive(Clone, Debug)]
pub enum Predicate {
    None,
    // K5 accepts standalone logical literals at prepare time but does
    // not evaluate them as ordinary row predicates.
    Boolean,
    // A scalar by itself is a legal expression but has no result cursor.
    Bare { field: Option<String>, literal: Option<Literal> },
    // OBJECT and FREETEXT_RANK are supplied by the cursor, not by an
    // attribute slot. Preserve IS [NOT] NULL until prefix NOT is checked.
    PseudoNull(bool),
    // K5 parses a comparison with no field but cannot use it as a search
    // condition. A simple equality/range fails during optimization; other
    // forms (including <> and prefix NOT) fail when opening the cursor.
    ConstantCondition { comparison: Option<Comparison>, operator: &'static str },
    Contains(String),
    FieldContains {
        field: String, text: String, name_alias: bool, literal: Literal,
        // KODEKS_NAME = '...' uses a word mask but is still a scalar
        // comparison when NOT is pushed to the leaves of the syntax tree.
        comparison: bool,
    },
    FreeText(String, Option<Box<FreeTextLinks>>),
    Hyperlinked(u32, Option<String>),
    // Function syntax and referenced fields bind during prepare. K5 reports
    // an unknown scalar function at execution (even with an empty result).
    UnknownFunction { fields: Vec<String> },
    InvalidOperand { operator: &'static str, fields: Vec<String>, literal: Option<Literal> },
    Compare {
        field: String,
        op: Comparison,
        value: String,
        literal: Literal,
        // A computed key does not necessarily survive the round trip
        // through the shorter KS display string. Kept only for expressions.
        folded: Option<Box<SqlNumber>>,
    },
    // Preserve the spelling of NOT IN, distinct from NOT (x IN (...)).
    // Literal membership and a prefix NOT have different type checks.
    // Keep the original operator until after expression validation.
    InList {
        field: Option<String>,
        arms: Box<Predicate>,
        negated: bool,
    },
    InQuery(String, Box<Select>, bool),
    Set {
        field: String,
        ids: Arc<Vec<u32>>,
    },
    Not(Box<Predicate>),
    All,
    IsNull {
        field: String,
        name_alias: bool,
        negated: bool,
    },
    Link {
        field: String,
        oid: u32,
    },
    Text {
        field: String,
        value: String,
        like: bool,
        negated: bool,
        literal: Literal,
    },
    And(Box<Predicate>, Box<Predicate>),
    Between(Box<Predicate>, Box<Predicate>, bool),
    Or(Box<Predicate>, Box<Predicate>),
}
/// Resolve SQL names once against DataBase.Struct, then use numeric IDs in
/// every volume. Older volumes may retain an earlier name for the same field.
#[derive(Clone, Debug)]
pub enum BoundPredicate {
    None,
    Between {
        attribute: u16,
        kind: u16,
        lower: String,
        upper: String,
    },
    Compare {
        attribute: u16,
        kind: u16,
        op: Comparison,
        value: String,
    },
    Number {
        attribute: u16,
        op: Comparison,
        value: SqlNumber,
    },
    Not(Box<BoundPredicate>),
    Oid(u32),
    OidRange { lower: u32, upper: u32 },
    Set {
        attribute: Option<u16>,
        ids: Arc<Vec<u32>>,
    },
    All,
    IsNull {
        attribute: u16,
        kind: u16,
        negated: bool,
    },
    Link {
        attribute: u16,
        oid: u32,
    },
    Text {
        attribute: u16,
        kind: u16,
        pattern: Matcher,
        folded: String,
        like: bool,
    },
    And(Box<BoundPredicate>, Box<BoundPredicate>),
    Or(Box<BoundPredicate>, Box<BoundPredicate>),
}
impl BoundPredicate {
    fn oid_range(lower: u32, upper: u32) -> Self {
        if lower > upper { Self::None }
        else if lower == upper { Self::Oid(lower) }
        else { Self::OidRange { lower, upper } }
    }
    fn oid_comparison(op: Comparison, value: u32) -> Self {
        use Comparison::*;
        match op {
            Eq => Self::Oid(value),
            Ne => Self::Not(Box::new(Self::Oid(value))),
            // The original one-sided cursor always reads the lower-bound
            // slot, even when the comparison only filled the upper slot.
            Lt | Le if crate::settings::kodweb_sql() => Self::All,
            Gt if crate::settings::kodweb_sql() => Self::oid_range(value.wrapping_add(1), u32::MAX),
            Ge => Self::oid_range(value, u32::MAX),
            Le => Self::oid_range(0, value),
            Gt => value.checked_add(1).map_or(Self::None, |lo| Self::oid_range(lo, u32::MAX)),
            Lt => value.checked_sub(1).map_or(Self::None, |hi| Self::oid_range(0, hi)),
        }
    }

    fn oid_between(lower: u32, upper: u32, negated: bool) -> Self {
        if !crate::settings::kodweb_sql() {
            let range = Self::oid_range(lower, upper);
            return if negated { Self::Not(Box::new(range)) } else { range };
        }
        // Native NOT BETWEEN sets *two* bounds on the same cursor. The
        // endpoints are DWORDs; e.g. decrementing zero gives the last OID.
        let (lo, hi) = if negated {
            (upper.wrapping_add(1), lower.wrapping_sub(1))
        } else {
            (lower, upper)
        };
        if lo > hi {
            return Self::None;
        }
        // A range ends in one 32-bit index word. The original mask fills
        // in lower bits only for odd words. In even words, keep the bit
        // at hi and all earlier whole words. Use ordinary indexed ranges
        // so intersection, full-text search and row checks see the same set.
        if hi & 32 != 0 || hi & 31 == 0 {
            return Self::oid_range(lo, hi);
        }
        let last_word = hi & !31;
        if lo >= last_word {
            return Self::Oid(hi);
        }
        Self::Or(Box::new(Self::oid_range(lo, last_word - 1)), Box::new(Self::Oid(hi)))
    }

    fn oid_interval(&self) -> Option<(u32, u32)> {
        match self {
            Self::None => Some((1, 0)),
            Self::Oid(id) => Some((*id, *id)),
            Self::OidRange { lower, upper } => Some((*lower, *upper)),
            _ => None,
        }
    }
    fn and(a: Self, b: Self) -> Self {
        if let (Some((al, au)), Some((bl, bu))) = (a.oid_interval(), b.oid_interval()) {
            Self::oid_range(al.max(bl), au.min(bu))
        } else {
            Self::And(Box::new(a), Box::new(b))
        }
    }
    /// Streams must be decoded for stream predicates (including IS NULL).
    pub(crate) fn scalar_only(&self) -> bool {
        match self {
            Self::None | Self::All | Self::Oid(_) | Self::OidRange { .. } | Self::Set { .. } | Self::Link { .. } => true,
            Self::Number { .. } => true,
            Self::Between { kind, .. } | Self::Compare { kind, .. }
            | Self::IsNull { kind, .. } | Self::Text { kind, .. } => matches!(kind, 1 | 2 | 3 | 5 | 12 | 13),
            Self::Not(p) => p.scalar_only(),
            Self::And(a, b) | Self::Or(a, b) => a.scalar_only() && b.scalar_only(),
        }
    }
    /// Exact OID restrictions already resolved in this database context need
    /// only the winning mounted record, not an OID lookup in every volume.
    pub fn oid_candidates(&self) -> Option<Vec<u32>> {
        match self {
            Self::None => Some(vec![]),
            Self::Oid(id) => Some(vec![*id]),
            Self::Set {
                attribute: None,
                ids,
            } => Some(ids.as_ref().clone()),
            Self::And(a, b) => match (a.oid_candidates(), b.oid_candidates()) {
                (Some(a), Some(b)) => Some(if a.len() <= b.len() { a } else { b }),
                (a, b) => a.or(b),
            },
            Self::Or(a, b) => {
                let mut a = a.oid_candidates()?;
                a.extend(b.oid_candidates()?);
                a.sort_unstable();
                a.dedup();
                Some(a)
            }
            _ => None,
        }
    }
    /// Prefer an exact identity to an attribute scan, regardless of SQL order.
    pub fn index_cost(&self) -> u32 {
        match self {
            Self::None | Self::Oid(_) => 0,
            Self::OidRange { lower, upper } => if upper.saturating_sub(*lower) <= 4096 { 1 } else { 50 },
            Self::Set {
                attribute: None, ..
            } => 0,
            Self::Set { ids, .. } => {
                if ids.len() > 256 {
                    100000
                } else if ids.len() > 32 {
                    50
                } else if ids.len() > 8 {
                    6
                } else {
                    2
                }
            }
            Self::Compare {
                kind: 1 | 12,
                op: Comparison::Eq,
                ..
            } => 1,
            Self::Link { .. } => 2,
            Self::Text {
                kind: 2 | 3,
                like: false,
                folded,
                ..
            } => {
                if folded.len() > 2 {
                    1
                } else {
                    4
                }
            }
            Self::Text { kind: 2 | 3, .. } => 3,
            Self::Compare { kind: 1 | 12, .. } => 5,
            Self::Between { kind: 1 | 12, .. } => 1,
            Self::And(a, b) => a.index_cost().min(b.index_cost()),
            Self::Or(a, b) => a.index_cost().saturating_add(b.index_cost()),
            _ => 100000,
        }
    }
    pub fn matches_record(
        &self,
        area: &crate::db::schema::Area,
        oid: u32,
        r: &crate::db::fields::Record,
    ) -> bool {
        use crate::db::fields::Value as F;
        // The native scan compares an unindexed TimeStamp as a scalar.
        // Projection (_getDate) still returns the complete list. Apply the
        // same rule when checking an index candidate against the live record.
        let values = |attribute: u16, kind: u16| {
            let scalar = kind == 12 && area.fields.get(&attribute).is_some_and(|f| f.flags & 1 == 0);
            r.fields.iter()
                .filter(move |f| f.id == attribute && f.wire_type == kind)
                .take(if scalar { 1 } else { usize::MAX })
        };
        match self {
            Self::None => false,
            Self::Between {
                attribute,
                kind,
                lower,
                upper,
            } => values(*attribute, *kind).any(|f| {
                comparison_matches(f, *kind, Comparison::Ge, lower)
                    && comparison_matches(f, *kind, Comparison::Le, upper)
            }),
            Self::Compare {
                attribute,
                kind,
                op,
                value,
            } => values(*attribute, *kind)
                .any(|f| comparison_matches(f, *kind, *op, value)),
            Self::Number { attribute, op, value } => values(*attribute, 13).any(|f| {
                matches!(&f.value, F::Decimal(bytes)
                    if SqlNumber::from_native(bytes).is_ok_and(|n| op.accepts(n.cmp(*value))))
            }),
            Self::Not(p) => !p.matches_record(area, oid, r),
            Self::All => true,
            Self::Oid(expected) => oid == *expected,
            Self::OidRange { lower, upper } => (*lower..=*upper).contains(&oid),
            Self::Set {
                attribute: None,
                ids,
            } => ids.binary_search(&oid).is_ok(),
            Self::Set {
                attribute: Some(attribute),
                ids,
            } => r.fields.iter().any(|f| {
                f.id == *attribute
                    && f.wire_type == 5
                    && matches!(f.value, F::Integer(v) if ids.binary_search(&v).is_ok())
            }),
            Self::And(a, b) => a.matches_record(area, oid, r) && b.matches_record(area, oid, r),
            Self::Or(a, b) => a.matches_record(area, oid, r) || b.matches_record(area, oid, r),
            Self::IsNull {
                attribute,
                kind,
                negated,
            } => {
                r.fields
                    .iter()
                    .any(|f| f.id == *attribute && f.wire_type == *kind)
                    == *negated
            }
            Self::Link { attribute, oid } => r.fields.iter().any(|f| {
                f.id == *attribute && f.wire_type == 5 && matches!(f.value,F::Integer(v) if v==*oid)
            }),
            Self::Text {
                attribute, pattern, ..
            } => r.fields.iter().any(|f| {
                f.id == *attribute
                    && matches!(&f.value,F::String(v) if pattern.is_match(&crate::db::decode(v)))
            }),
        }
    }
}
fn comparison_matches(
    f: &crate::db::fields::Field,
    kind: u16,
    op: Comparison,
    value: &str,
) -> bool {
    use crate::db::fields::Value as F;
    if kind == 2 {
        // An OID restriction can move this check from the index to the record.
        return matches!(&f.value, F::String(v) if op.accepts(crate::db::compare_text_to(value)(v)));
    }
    let text = match &f.value {
        F::String(v) => crate::db::decode(v),
        F::Date(v) => format!(
            "{:04}-{:02}-{:02}",
            i16::from_le_bytes([v[0], v[1]]),
            v[2],
            v[3]
        ),
        F::Timestamp(v) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            u16::from_be_bytes([v[0], v[1]]),
            v[2],
            v[3],
            v[4],
            v[5],
            v[6],
            v[7] as u16 * 10
        ),
        _ => return false,
    };
    let order = if kind == 3 {
        numeric_cmp(&text, value)
    } else {
        Some(text.as_str().cmp(value))
    };
    order.is_some_and(|order| op.accepts(order))
}

impl Predicate {
    // A prefix NOT on these operators acts on the cursor result, not
    // on the indexed key. NOT IN etc. are distinct, infix operators.
    pub(crate) fn post_cursor_not(&self) -> bool {
        matches!(self, Self::InList { .. } | Self::Between(..) | Self::Text { like: true, .. }
            | Self::IsNull { .. } | Self::PseudoNull(_) | Self::Hyperlinked(..)
            | Self::Contains(_) | Self::FieldContains { comparison: false, .. })
    }

    // Never descend into another SELECT: it opens its own cursor.
    pub(crate) fn has_empty_context(&self) -> bool {
        match self {
            Self::Contains(text) | Self::FieldContains { text, .. } => text.is_empty(),
            Self::And(a, b) | Self::Or(a, b) => a.has_empty_context() || b.has_empty_context(),
            Self::Not(p) => p.has_empty_context(),
            _ => false,
        }
    }
    pub fn has_context(&self) -> bool {
        self.uses_search(true)
    }

    pub(crate) fn needs_text_filter(&self) -> bool {
        self.uses_search(false)
    }

    fn uses_search(&self, include_hyperlinks: bool) -> bool {
        match self {
            Self::Contains(_) | Self::FreeText(..) => true,
            Self::Hyperlinked(..) => include_hyperlinks,
            Self::And(a, b) | Self::Or(a, b) => {
                a.uses_search(include_hyperlinks) || b.uses_search(include_hyperlinks)
            }
            Self::Not(p) => p.uses_search(include_hyperlinks),
            _ => false,
        }
    }
    pub fn without_context(&self) -> Self {
        match self {
            Self::Contains(_) | Self::FreeText(..) | Self::Hyperlinked(..) => Self::All,
            Self::Not(p) if p.has_context() => Self::All,
            Self::And(a, b) => {
                Self::And(Box::new(a.without_context()), Box::new(b.without_context()))
            }
            Self::Or(a, b) => {
                Self::Or(Box::new(a.without_context()), Box::new(b.without_context()))
            }
            p => p.clone(),
        }
    }
    pub fn resolve_context(
        &self,
        query: &dyn Fn(Search<'_>) -> Result<Vec<u32>, String>,
    ) -> Result<Self, String> {
        Ok(match self {
            Self::Contains(s) if s.is_empty() => Self::None,
            Self::Contains(s) => Self::oid_set("OID", &query(Search::Contains(s))?),
            Self::FreeText(s, rules) => Self::oid_set("OID", &query(Search::FreeText(s, rules.as_deref()))?),
            Self::Hyperlinked(id, label) => Self::oid_set("OID", &query(Search::Hyperlink(*id, label.as_deref()))?),
            Self::And(a, b) => Self::And(
                Box::new(a.resolve_context(query)?),
                Box::new(b.resolve_context(query)?),
            ),
            Self::Or(a, b) => Self::Or(
                Box::new(a.resolve_context(query)?),
                Box::new(b.resolve_context(query)?),
            ),
            Self::Not(p) => Self::Not(Box::new(p.resolve_context(query)?)),
            p => p.clone(),
        })
    }
    pub fn oid_set(field: &str, ids: &[u32]) -> Self {
        match ids.len() {
            0 => Self::None,
            1 => Self::Link {
                field: field.into(),
                oid: ids[0],
            },
            _ => {
                let mut ids = ids.to_vec();
                ids.sort_unstable();
                ids.dedup();
                Self::Set {
                    field: field.into(),
                    ids: Arc::new(ids),
                }
            }
        }
    }
    pub fn has_subquery(&self) -> bool {
        match self {
            Self::InQuery(..) => true,
            Self::And(a, b) | Self::Or(a, b) => a.has_subquery() || b.has_subquery(),
            Self::Not(p) => p.has_subquery(),
            _ => false,
        }
    }
    /// A superset used only to obtain a bounded driving set for a semijoin.
    pub fn without_subqueries(&self) -> Self {
        match self {
            Self::InQuery(..) => Self::All,
            Self::Not(p) if p.has_subquery() => Self::All,
            Self::And(a, b) => Self::And(
                Box::new(a.without_subqueries()),
                Box::new(b.without_subqueries()),
            ),
            Self::Or(a, b) => Self::Or(
                Box::new(a.without_subqueries()),
                Box::new(b.without_subqueries()),
            ),
            p => p.clone(),
        }
    }
    pub fn resolve(
        &self,
        query: &mut dyn FnMut(&str, &Select) -> Result<Self, String>,
    ) -> Result<Self, String> {
        Ok(match self {
            Self::InQuery(field, nested, _) => query(field, nested)?,
            Self::And(a, b) => Self::And(Box::new(a.resolve(query)?), Box::new(b.resolve(query)?)),
            Self::Or(a, b) => Self::Or(Box::new(a.resolve(query)?), Box::new(b.resolve(query)?)),
            Self::Not(p) => Self::Not(Box::new(p.resolve(query)?)),
            p => p.clone(),
        })
    }
    fn oid_value(&self) -> Result<Option<(Comparison, u32)>, String> {
        let Self::Compare { field, op, literal, value, .. } = self else { return Ok(None); };
        if !field.eq_ignore_ascii_case("OID") {
            return Ok(None);
        }
        if literal.kind != LiteralType::Number {
            return Err("SQL OID comparison requires an integer".into());
        }
        Ok(Some((*op, value.parse().map_err(|_| "SQL OID literal invalid")?)))
    }

    // A prefix NOT is applied to the comparison before the index cursor
    // is created. Complementing its final set is not equivalent for OID.
    fn bind_negated(
        &self,
        area: &crate::db::schema::Area,
        root: Option<&std::path::Path>,
    ) -> Result<BoundPredicate, String> {
        use BoundPredicate as Bound;
        if crate::settings::kodweb_sql() {
            if let Some((op, value)) = self.oid_value()? {
                return Ok(Bound::oid_comparison(op.negated(), value));
            }
            match self {
                Self::Not(p) => return p.bind_in(area, root),
                Self::And(a, b) => return Ok(Bound::Or(
                    Box::new(a.bind_negated(area, root)?),
                    Box::new(b.bind_negated(area, root)?),
                )),
                Self::Or(a, b) => return Ok(Bound::and(
                    a.bind_negated(area, root)?, b.bind_negated(area, root)?,
                )),
                _ => {}
            }
        }
        // All scalar comparisons on the unquoted name map to the same
        // name mask, including an inequality obtained from prefix NOT.
        if matches!(self, Self::FieldContains { comparison: true, .. }) {
            return self.bind_in(area, root);
        }
        let inner = self.bind_in(area, root)?;
        // Negation acts on the operator before the field's occurrences
        // are scanned. A missing amount does not match either comparison.
        if let Bound::Number { attribute, op, value } = inner {
            return Ok(Bound::Number { attribute, op: op.negated(), value });
        }
        if matches!(inner, Bound::Between { kind: 2, .. }) {
            return Err("SQL comparison type mismatch for NOT BETWEEN".into());
        }
        Ok(Bound::Not(Box::new(inner)))
    }

    pub fn bind(&self, area: &crate::db::schema::Area) -> Result<BoundPredicate, String> {
        self.bind_in(area, None)
    }
    pub(crate) fn bind_in(&self, area: &crate::db::schema::Area, root: Option<&std::path::Path>) -> Result<BoundPredicate, String> {
        Ok(match self {
            Self::Boolean => return Err(super::host::api_error(600, "")),
            Self::Bare { .. } => return Err(super::sql_errors::not_a_search()),
            Self::PseudoNull(negated) => if *negated { BoundPredicate::All } else { BoundPredicate::None },
            Self::ConstantCondition { .. } => return Err("SQL comparison type mismatch for constant".into()),
            Self::Not(p) if matches!(p.as_ref(), Self::IsNull { .. }) =>
                return Err("SQL comparison type mismatch for NOT IS NULL".into()),
            Self::Or(a,b) if matches!(**a, Self::Boolean) != matches!(**b, Self::Boolean) =>
                return Err("SQL comparison type mismatch for OR".into()),
            Self::UnknownFunction {..} => return Err(super::host::api_error(668,
                "Ошибка выполнения SQL HY000 \nНеизвестная функция")),
            Self::InvalidOperand {operator,..} => return Err(format!("SQL comparison type mismatch for {operator}")),
            Self::FieldContains {field,text,name_alias,..} => {
                let definition=if *name_alias {area.fields.get(&1)} else {area.fields.values().find(|f|f.name==*field)}
                    .ok_or_else(||format!("SQL field {field} absent"))?;
                if !matches!(definition.kind,2|3){return Err("CONTAINS field must be a string".into());}
                BoundPredicate::Text{attribute:definition.id,kind:definition.kind,
                    pattern:Matcher::Contains(field_contains::parse(text, root)?),folded:String::new(),like:true}
            }
            Self::None => BoundPredicate::None,
            Self::Set { field, ids } => {
                let attribute = if field.eq_ignore_ascii_case("OID") {
                    None
                } else {
                    match (Self::Link {
                        field: field.clone(),
                        oid: 0,
                    })
                    .bind(area)?
                    {
                        BoundPredicate::Link { attribute, .. } => Some(attribute),
                        _ => return Err("invalid SQL set field".into()),
                    }
                };
                BoundPredicate::Set {
                    attribute,
                    ids: ids.clone(),
                }
            }
            Self::Contains(_) | Self::FreeText(..) | Self::Hyperlinked(..) => {
                return Err("context search must be resolved before binding".into())
            }
            Self::Compare {
                field,
                op,
                value,
                literal,
                folded,
            } => {
                if let Some((op, value)) = self.oid_value()? {
                    return Ok(BoundPredicate::oid_comparison(op, value));
                }
                let f = area
                    .fields
                    .values()
                    .find(|f| f.name == *field)
                    .ok_or_else(|| format!("SQL field {field} absent"))?;
                // Numeric equality is a link lookup only when the field is
                // actually a reference. Amounts retain the original decimal.
                if f.kind == 5 && *op == Comparison::Eq && literal.kind == LiteralType::Number {
                    return Ok(BoundPredicate::Link {
                        attribute: f.id,
                        oid: Token::link_value(value)?,
                    });
                }
                if !literal.accepts(f.kind) {
                    return Err(format!("SQL comparison type mismatch for {field}"));
                }
                if f.kind == 13 {
                    let value = match folded {
                        Some(number) => **number,
                        None => SqlNumber::parse(value)?,
                    };
                    return Ok(BoundPredicate::Number { attribute: f.id, op: *op, value });
                }
                // A DATE bound on a Timestamp denotes midnight.
                let value = if f.kind == 12 && literal.kind == LiteralType::Date {
                    format!("{value} 00:00:00.000")
                } else {
                    value.clone()
                };
                BoundPredicate::Compare {
                    attribute: f.id,
                    kind: f.kind,
                    op: *op,
                    value,
                }
            }
            Self::InList { arms, negated, .. } => {
                if *negated { arms.bind_negated(area, root)? } else { arms.bind_in(area, root)? }
            }
            Self::InQuery(..) => return Err("SQL subquery must be resolved before binding".into()),
            Self::Not(p) if matches!(p.as_ref(), Self::Text { like: true, .. }) =>
                return Err("SQL comparison type mismatch for NOT LIKE".into()),
            Self::Not(p) => p.bind_negated(area, root)?,
            Self::All => BoundPredicate::All,
            // OID is a pseudo-column, not a nullable attribute. K5's
            // IS NULL tests for a stored attribute slot, absent for OID.
            Self::IsNull { field, negated, .. } if field == "OID" =>
                if *negated { BoundPredicate::None } else { BoundPredicate::All },
            Self::IsNull { field, name_alias, negated } => {
                let f = if *name_alias { area.fields.get(&1) }
                    else { area.fields.values().find(|f| f.name == *field) }
                    .ok_or_else(|| format!("SQL field {field} absent from area {}", area.name))?;
                BoundPredicate::IsNull {
                    attribute: f.id,
                    kind: f.kind,
                    negated: *negated,
                }
            }
            Self::Link { field, oid } => {
                if field.eq_ignore_ascii_case("OID") {
                    return Ok(BoundPredicate::Oid(*oid));
                }
                let f = area
                    .fields
                    .values()
                    .find(|f| f.name == *field)
                    .ok_or_else(|| format!("SQL field {field} absent from area {}", area.name))?;
                if f.kind != 5 {
                    return Err(format!(
                        "SQL comparison type mismatch for {field}: expected link, native type {}",
                        f.kind
                    ));
                }
                BoundPredicate::Link {
                    attribute: f.id,
                    oid: *oid,
                }
            }
            Self::And(a, b) => {
                BoundPredicate::and(a.bind_in(area, root)?, b.bind_in(area, root)?)
            }
            Self::Between(a, b, negated) => {
                if let (Some((Comparison::Ge, lo)), Some((Comparison::Le, hi))) =
                    (a.oid_value()?, b.oid_value()?)
                {
                    return Ok(BoundPredicate::oid_between(lo, hi, *negated));
                }
                let a = a.bind_in(area, root)?;
                let b = b.bind_in(area, root)?;
                let BoundPredicate::Compare {
                    attribute,
                    kind,
                    value: lower,
                    ..
                } = a
                else {
                    return Err("SQL BETWEEN lower comparison required".into());
                };
                let BoundPredicate::Compare {
                    attribute: other,
                    kind: other_kind,
                    value: upper,
                    ..
                } = b
                else {
                    return Err("SQL BETWEEN upper comparison required".into());
                };
                if attribute != other || kind != other_kind {
                    return Err("SQL BETWEEN bound types differ".into());
                }
                // The native NOT BETWEEN operator on a field runs two
                // inclusive comparisons. Both endpoints match, absent fields
                // match neither, and different occurrences may satisfy each arm.
                if *negated {
                    BoundPredicate::Or(
                        Box::new(BoundPredicate::Compare { attribute, kind, op: Comparison::Le, value: lower }),
                        Box::new(BoundPredicate::Compare { attribute, kind, op: Comparison::Ge, value: upper }),
                    )
                } else {
                    BoundPredicate::Between { attribute, kind, lower, upper }
                }
            }
            Self::Or(a, b) => BoundPredicate::Or(Box::new(a.bind_in(area, root)?), Box::new(b.bind_in(area, root)?)),
            Self::Text { field, value, like, negated, .. } => {
                if field.eq_ignore_ascii_case("OID") {
                    if *like { return Err("SQL comparison type mismatch for OID LIKE".into()); }
                    return Ok(BoundPredicate::Oid(
                        value.parse().map_err(|_| "SQL OID literal invalid")?,
                    ));
                }
                let f = area
                    .fields
                    .values()
                    .find(|f| f.name == *field)
                    .ok_or_else(|| format!("SQL field {field} absent from area {}", area.name))?;
                if !matches!(f.kind, 2 | 3) {
                    return Err(format!(
                        "SQL comparison type mismatch for {field}: expected string, native type {}",
                        f.kind
                    ));
                }
                // LIKE '' and NOT LIKE '' both give no rows. K5 also returns
                // no rows for a negative mask on a VARCHARNUMBER column.
                if *like && (value.is_empty() || (*negated && f.kind == 3)) {
                    return Ok(BoundPredicate::None);
                }
                let matched = BoundPredicate::Text {
                    attribute: f.id,
                    kind: f.kind,
                    pattern: matcher(value, *like)?,
                    folded: value.to_lowercase(),
                    like: *like,
                };
                if *negated {
                    // The complement alone would also include absent fields.
                    BoundPredicate::and(
                        BoundPredicate::IsNull { attribute: f.id, kind: f.kind, negated: true },
                        BoundPredicate::Not(Box::new(matched)),
                    )
                } else { matched }
            }
        })
    }
}
#[derive(Clone, Debug)]
pub struct Select {
    pub area: String,
    pub projection: Projection,
    pub distinct: bool,
    pub predicate: Predicate,
    pub order: Vec<(String, bool)>,
    pub order_kinds: Vec<OrderKind>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OrderKind { Field, Name, Rank, Number }

pub(super) struct OrderItem {
    pub span: std::ops::Range<usize>,
    pub qualifier: Option<String>,
    pub field: String,
    pub kind: OrderKind,
    pub descending: bool,
}

impl Select {
    /// Validate even when the WHERE condition produces no rows.
    pub fn fields(
        &self,
        area: &crate::db::schema::Area,
    ) -> Result<Vec<Option<(u16, u16)>>, String> {
        self.projection.resolve(area)
            .0
            .iter()
            .map(|column| {
                if !column.is_field() {
                    return Ok(None);
                }
                let name = column.name();
                let f = column.definition(area)
                    .ok_or_else(|| format!("SQL field {name} absent from area {}", area.name))?;
                if !matches!(f.kind, 1 | 2 | 3 | 4 | 5 | 8 | 12 | 13 | 14) {
                    return Err(format!(
                        "SQL projection for {name}, native type {}, is not implemented",
                        f.kind
                    ));
                }
                Ok(Some((f.id, f.kind)))
            })
            .collect()
    }
}
#[derive(Clone, Debug)]
pub(super) struct Token(pub char, pub String, std::ops::Range<u16>);

impl Token {
    fn at(kind: char, text: String, start: usize, end: usize) -> Self {
        // The lexer rejects statements above 16 KiB. Keeping the two
        // offsets next to the tag avoids enlarging every token on x64.
        Self(kind, text, start as u16..end as u16)
    }

    pub(super) fn span(&self) -> std::ops::Range<usize> {
        usize::from(self.2.start)..usize::from(self.2.end)
    }

    fn literal(&self, name_alias: bool) -> Literal {
        let quoted = self.0 == '\'';
        let inset = u16::from(quoted && self.2.end > self.2.start);
        Literal {
            kind: if quoted { LiteralType::String } else { LiteralType::Number },
            start: self.2.start + inset,
            end: self.2.end - inset,
            name_alias,
        }
    }

    fn integer(&self) -> Result<u32, String> {
        Self::link_value(&self.1)
    }

    // Compare an unsigned, integral object number to a decimal literal.
    // Keep the fractional tail, even beyond LongDouble precision. In exact
    // mode 5 < 5.01 and 5 <> 5.01 are both true. Rounding to an integer
    // before binding would make both comparisons false.
    fn exact_oid(&self, op: Comparison) -> Result<Predicate, String> {
        use Comparison::*;
        let text = self.1.as_str();
        let magnitude = text.strip_prefix('-').unwrap_or(text);
        let (mantissa, exponent) = match magnitude.split_once(['e', 'E']) {
            Some((m, e)) => (m, e.parse::<i32>().map_err(|_| "SQL numeric literal invalid")?),
            None => (magnitude, 0),
        };
        let point = mantissa.find('.').unwrap_or(mantissa.len());
        let digits = mantissa.bytes().filter(|&b| b != b'.');
        let mut integer = 0u32;
        let mut fraction = false;
        let mut above = false;
        let mut left = point as i64 + i64::from(exponent);
        for d in digits {
            if !d.is_ascii_digit() {
                return Err("SQL numeric literal invalid".into());
            }
            if left <= 0 {
                fraction |= d != b'0';
            } else if let Some(v) = integer.checked_mul(10)
                .and_then(|v| v.checked_add(u32::from(d - b'0')))
            {
                integer = v;
            } else {
                above = true;
            }
            left -= 1;
        }
        // No allocation or loop proportional to the exponent.
        if left > 0 && integer != 0 {
            match u32::try_from(left).ok().and_then(|p| 10u32.checked_pow(p))
                .and_then(|p| integer.checked_mul(p))
            {
                Some(n) => integer = n,
                None => above = true,
            }
        }
        above |= integer == u32::MAX && fraction;
        let below = text.starts_with('-') && (above || integer != 0 || fraction);
        let (op, oid) = if below || above {
            let order = if below { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less };
            return Ok(if op.accepts(order) { Predicate::All } else { Predicate::None });
        } else if fraction {
            match op {
                Eq => return Ok(Predicate::None),
                Ne => return Ok(Predicate::All),
                Lt | Le => (Le, integer),
                Gt | Ge => (Ge, integer + 1),
            }
        } else {
            (op, integer)
        };
        let field = "OID".to_string();
        if matches!(op, Eq | Ne) {
            let p = Predicate::Link { field, oid };
            Ok(if op == Ne { Predicate::Not(Box::new(p)) } else { p })
        } else {
            Ok(Predicate::Compare { field, op, value: oid.to_string(), literal: self.literal(false), folded: None })
        }
    }

    fn link_value(text: &str) -> Result<u32, String> {
        if let Ok(n) = text.parse::<i64>() {
            if (i32::MIN as i64..=u32::MAX as i64).contains(&n) {
                return Ok(n as u32);
            }
        }
        // A decimal in a link predicate is converted before the lookup.
        // Do not use f64 or truncate before comparing an OID boundary.
        let n = super::runtime::decimal::SqlNumber::parse(text)?;
        Ok(super::sql_values::long_double_integer(&n.to_native()))
    }

    // Quoting protects an identifier. Reserved words are case sensitive,
    // so an alias such as "order" must also survive JOIN detection.
    pub(super) fn is_identifier(&self) -> bool {
        self.0 == '"' || (self.0 == 'w' && !matches!(self.1.as_str(),
            "SELECT" | "ALL" | "DISTINCT" | "FROM" | "WHERE" | "ORDER" | "BY" |
            "ASC" | "DESC" | "OR" | "AND" | "IS" | "NOT" | "FALSE" | "TRUE" |
            "BETWEEN" | "LIKE" | "UPDATE" | "SET" | "DELETE" | "NULL" | "JOIN" |
            "CROSS" | "INNER" | "OUTER" | "UNION" | "LEFT" | "RIGHT" | "FULL" |
            "NATURAL" | "ON" | "USING" | "AS" | "OID" | "OBJECT" | "CONTAINS" |
            "HYPERLINKED" | "FREETEXT" | "FREETEXT_RANK" | "KODEKS_WHERE_COND" |
            "KODEKS_NAME" | "KODEKS_DOCLIST" | "IN" | "CREATE" | "TABLE" | "INDEX" |
            "TEXTINDEX" | "VERSION53" | "COMPRESSED" | "DATE" | "VARCHAR" |
            "VARCHARNUMBER" | "BINARY" | "TIMESTAMP" | "DOUBLE" | "TEXT" |
            "OID_TYPE" | "OID_TYPE_ARRAY" | "ALTER" | "ADD" | "DROP" | "MODIFY" |
            "NOSORT" | "HIDDEN" | "REFERENCES" | "INSERT" | "INTO" | "VALUES" |
            "ATTRIBUTES" | "PROTECT"))
    }

    pub(super) fn alias_name(&self) -> Result<String, String> {
        if self.is_identifier() && !self.1.is_empty() {
            Ok(self.1.clone())
        } else {
            Err("SQL identifier expected".into())
        }
    }
}
// A predicate term reduces to a field or to an index key. Invalid
// operations retain their referenced names for prepare-time resolution.
#[derive(Clone)]
enum Operand {
    Field(String, bool),
    Pseudo,
    Literal(Token, Option<SqlNumber>),
    Date(Literal, String),
    Invalid(&'static str, Vec<String>),
    Function(Vec<String>),
}

impl Operand {
    fn references(self, fields: &mut Vec<String>) {
        match self {
            Self::Field(name, false) => fields.push(name),
            Self::Function(names) | Self::Invalid(_, names) => fields.extend(names),
            _ => {}
        }
    }

    fn location(&self) -> Option<Literal> {
        match self {
            Self::Literal(t, _) => Some(t.literal(false)),
            Self::Date(literal, _) => Some(*literal),
            _ => None,
        }
    }

    // For a non-scalar list operand, resolve every referenced column
    // once. Expanding the left expression into every IN arm would multiply
    // the storage for its arguments by the length of the list.
    fn invalid_list(self, values: Vec<Self>) -> Predicate {
        let operator = match &self {
            Self::Function(_) => None,
            Self::Invalid(op, _) => Some(*op),
            Self::Field(_, true) => Some("NAME"),
            Self::Pseudo => Some("Pseudo field"),
            _ => unreachable!(),
        };
        let mut fields = Vec::new();
        self.references(&mut fields);
        for value in values { value.references(&mut fields); }
        if let Some(operator) = operator {
            Predicate::InvalidOperand { operator, fields, literal: None }
        } else {
            Predicate::UnknownFunction { fields }
        }
    }

    fn unresolved(a: Self, b: Self) -> Predicate {
        if (matches!(a, Self::Pseudo) && b.location().is_some())
            || (matches!(b, Self::Pseudo) && a.location().is_some())
        {
            return Predicate::InvalidOperand {
                operator: "Pseudo field", fields: Vec::new(), literal: b.location(),
            };
        }
        let invalid = match (&a, &b) {
            (Self::Function(_), _) | (_, Self::Function(_)) => None,
            (Self::Invalid(op, _), _) | (_, Self::Invalid(op, _)) => Some(*op),
            _ => Some("Two fields condition"),
        };
        let mut fields = Vec::new();
        a.references(&mut fields);
        b.references(&mut fields);
        match invalid {
            None => Predicate::UnknownFunction { fields },
            Some(operator) => Predicate::InvalidOperand { operator, fields, literal: None },
        }
    }

    fn comparison(self, op: Comparison, rhs: Self) -> Result<Predicate, String> {
        use Operand::*;
        let (field, alias, op, value) = match (self, rhs) {
            (Field(f, alias), value @ (Literal(..) | Date(..))) => (f, alias, op, value),
            (value @ (Literal(..) | Date(..)), Field(f, alias)) => (f, alias, op.reversed(), value),
            (Function(ref names), Literal(..)) | (Literal(..), Function(ref names)) if names.is_empty() => {
                return Ok(Predicate::ConstantCondition {comparison: Some(op), operator: "!="});
            }
            (Literal(..) | Date(..), Literal(..) | Date(..)) => {
                return Ok(Predicate::ConstantCondition { comparison: Some(op), operator: "!=" });
            }
            (a, b) => return Ok(Self::unresolved(a, b)),
        };
        match value {
            Date(literal, value) => Ok(Predicate::Compare {field, op, value, literal, folded: None}),
            Literal(t, _) if alias && t.0 == '\'' => Parser::mask(field, alias, &t, false, true),
            Literal(t, folded) => Parser::scalar_comparison(field, op, &t, alias, folded),
            _ => unreachable!(),
        }
    }

    fn like(self, rhs: Self, negated: bool) -> Result<Predicate, String> {
        use Operand::*;
        match (self, rhs) {
            (Field(f, alias), Literal(t, _)) | (Literal(t, _), Field(f, alias)) =>
                Parser::mask(f, alias, &t, negated, false),
            (Literal(..), Literal(..)) => Ok(Predicate::ConstantCondition {
                comparison: None, operator: if negated { "Not Like" } else { "Like" },
            }),
            (a, b) => Ok(Self::unresolved(a, b)),
        }
    }
}

struct Parser<'a> {
    source: &'a str,
    schema: Option<&'a crate::db::schema::Schema>,
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    table_alias: Option<String>,
}
impl Parser<'_> {
    fn kw(&mut self, s: &str) -> bool {
        if self
            .tokens
            .get(self.at)
            .is_some_and(|t| t.0 == 'w' && (t.1 == s
                || matches!(s, "d" | "ts")
                    && t.1.eq_ignore_ascii_case(s)))
        {
            self.at += 1;
            true
        } else {
            false
        }
    }
    // The native cursor reports a zero-length token at the start of the
    // preceding operator if a clause ends before an operand is supplied.
    fn syntax_at(&self, i: usize, message: Issue) -> String {
        let span = self.tokens.get(i).map(|t| {
            let span = t.span();
            if t.0 != '\'' { return span; }
            let start = span.start + 1;
            // String diagnostics point inside the quotes. An empty token
            // uses the lexer's two-character placeholder width.
            let width = if t.1.is_empty() { 2 } else { t.1.chars().count() };
            let end = self.source[start..].char_indices().nth(width)
                .map_or(self.source.len(), |(at, _)| start + at);
            start..end
        }).unwrap_or_else(|| {
            let last = self.tokens.last();
            let at = last.map_or(0, |t| t.span().start + usize::from(t.0 == '\''));
            // EOF retains the preceding token's quote delimiters.
            let width = if last.is_some_and(|t| t.0 == '"') { 2 } else { 0 };
            let end = self.source[at..].char_indices().nth(width)
                .map_or(self.source.len(), |(offset, _)| at + offset);
            at..end
        });
        super::sql_errors::syntax(self.source, span, message)
    }

    fn expected(&self, i: usize, message: Issue) -> String {
        if self.tokens.get(i).is_some_and(|t| t.0 == 'w' && t.1 == "FROM") {
            let mut at = i.saturating_sub(1);
            if at > 0 && matches!(self.tokens[at].0, '>' | '<' | '=')
                && matches!(self.tokens[at-1].0, '>' | '<' | '=') { at -= 1; }
            let start = self.tokens[at].span().start;
            super::sql_errors::syntax(self.source, start..start, message)
        } else { self.syntax_at(i, message) }
    }

    fn operand_expected(&self, i: usize) -> String {
        self.expected(i, Issue::MissingOperator)
    }

    fn projection_field(&mut self) -> Result<String, String> {
        if let Some(t) = self.tokens.get(self.at) {
            if t.0 == '"' || (t.0 == 'w' && !matches!(t.1.as_str(),"AS"|"FROM"|"NULL"|"WHERE"|"SELECT"|"ORDER")) {
                return self.id();
            }
        }
        Err(self.expected(self.at, Issue::MissingField))
    }

    fn sym(&mut self, c: char) -> bool {
        if self.tokens.get(self.at).is_some_and(|t| t.0 == c) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn id(&mut self) -> Result<String, String> {
        let t = self.tokens.get(self.at).ok_or("SQL identifier missing")?;
        if !matches!(t.0, 'w' | '"') {
            return Err("SQL identifier expected".into());
        }
        self.at += 1;
        Ok(t.1.clone())
    }
    fn alias(&mut self, projection: bool) -> Result<Option<String>, String> {
        if !self.kw("AS") {
            return Ok(None);
        }
        let at = self.at;
        if projection && self.tokens.get(at).is_some_and(|t| t.0 == 'w' && t.1 == "FROM") {
            if self.tokens.get(at + 1).is_some_and(|t| t.0 == 'w' && t.1 == "FROM") {
                return Err(self.syntax_at(at + 1, Issue::MissingTable));
            }
            return Err(self.expected(at, Issue::MissingAlias));
        }
        self.require_identifier(at, Issue::MissingAlias)?;
        self.id().map(Some)
    }

    fn require_identifier(&self, at: usize, message: Issue) -> Result<(), String> {
        match self.tokens.get(at) {
            Some(t) if t.0 == '"' && t.1.is_empty() => Err(self.syntax_at(at, Issue::EmptyName)),
            Some(t) if t.is_identifier() => Ok(()),
            _ => Err(self.syntax_at(at, message)),
        }
    }

    fn order_field(&mut self, first: bool) -> Result<(Option<String>, String, OrderKind), String> {
        let missing = Issue::OrderKeys;
        if let Some(t) = self.tokens.get(self.at) {
            let kind = match (t.0, t.1.as_str()) {
                ('n', _) => Some(OrderKind::Number),
                ('w', "KODEKS_NAME") => Some(OrderKind::Name),
                ('w', "FREETEXT_RANK") => Some(OrderKind::Rank),
                _ => None,
            };
            if let Some(kind) = kind {
                self.at += 1;
                return Ok((None, t.1.clone(), kind));
            }
        }
        self.require_identifier(self.at, if first { missing } else { Issue::ExtraComma })?;
        let field = self.id()?;
        if self.sym('.') {
            // A dot must be followed by an actual field identifier. Report
            // that token before attempting to resolve the table or alias.
            if self.kw("FREETEXT_RANK") {
                return Err(super::host::api_error(102, ""));
            }
            self.require_identifier(self.at, missing)?;
            return Ok((Some(field), self.id()?, OrderKind::Field));
        }
        Ok((None, field, OrderKind::Field))
    }

    // Both single-area statements and joins consume the same grammar.
    // Bind each item before reading the next separator or suffix.
    fn ordering(&mut self, mut bind: impl FnMut(&Self, OrderItem) -> Result<(), String>) -> Result<(), String> {
        if !self.kw("ORDER") { return Ok(()); }
        if !self.kw("BY") {
            return Err(self.syntax_at(self.at, Issue::MissingBy));
        }
        for n in 0..16 {
            let at = self.at;
            let (qualifier, field, kind) = self.order_field(n == 0)?;
            let span = super::sql_errors::order_span(self.source, &self.tokens[at], &field, qualifier.is_some());
            let reverse = self.kw("DESC");
            if !reverse { self.kw("ASC"); }
            // The default rank order is best match first. DESC reverses it.
            let descending = if kind == OrderKind::Rank { !reverse } else { reverse };
            bind(self, OrderItem { span, qualifier, field, kind, descending })?;
            if !self.sym(',') { return Ok(()); }
        }
        Err("SQL ordering limit".into())
    }

    fn matches_area(&self, name: &str, area: &str) -> bool {
        name == area || self.table_alias.as_deref() == Some(name)
    }
    fn qualified_operand(&mut self, area: &str) -> Result<Operand, String> {
        let qualifier = self.id()?;
        if !self.matches_area(&qualifier, area) || !self.sym('.') {
            return Err(super::host::api_error(102, ""));
        }
        let t = self.tokens.get(self.at).ok_or("SQL identifier missing")?;
        if !matches!(t.0, 'w' | '"') { return Err("SQL identifier expected".into()); }
        // Only OBJECT and OID may be qualified as scalar pseudo-fields.
        if t.0 == 'w' && matches!(t.1.as_str(), "KODEKS_NAME" | "FREETEXT_RANK") {
            return Err(super::host::api_error(102, ""));
        }
        self.at += 1;
        self.operand_token(t)
    }
    fn mask(field: String, name_alias: bool, token: &Token, negated: bool, comparison: bool) -> Result<Predicate, String> {
        if !matches!(token.0, '\'' | 'n') {
            return Err("SQL predicate requires a string literal or link OID".into());
        }
        // The unquoted pseudo-field is a context query on the primary
        // attribute. Quoted and ordinary column names use the entire value.
        if name_alias && token.0 == '\'' {
            Ok(Predicate::FieldContains { field, text: token.1.clone(), name_alias, literal: token.literal(name_alias), comparison })
        } else {
            Ok(Predicate::Text {
                field, value: token.1.clone(), like: true, negated,
                literal: token.literal(name_alias),
            })
        }
    }
    fn comparison_operator(&mut self) -> Result<Comparison, String> {
        Ok(if self.sym('=') {
            Comparison::Eq
        } else if self.sym('<') {
            if self.sym('=') { Comparison::Le }
            else if self.sym('>') { Comparison::Ne }
            else { Comparison::Lt }
        } else if self.sym('>') {
            if self.sym('=') { Comparison::Ge } else { Comparison::Gt }
        } else {
            return Err("SQL comparison expected".into());
        })
    }
    fn check_column(&self, area: &str, field: &str) -> Result<(), String> {
        if let Some(area) = self.schema.and_then(|schema| schema.area(area)) {
            super::sql_errors::field(area, field, self.source)?;
        }
        Ok(())
    }

    fn operand_token(&self, t: &Token) -> Result<Operand, String> {
        match t.0 {
            'n' | '\'' => Ok(Operand::Literal(t.clone(), None)),
            'w' if t.1 == "KODEKS_NAME" => Ok(Operand::Field(t.1.clone(), true)),
            'w' if t.1 == "OID" => Ok(Operand::Field(t.1.clone(), false)),
            'w' if matches!(t.1.as_str(), "OBJECT" | "FREETEXT_RANK") => Ok(Operand::Pseudo),
            '"' if t.1 == "OID" => Err(super::sql_errors::unknown_at(self.source, &t.1, t.span())),
            _ if t.is_identifier() => Ok(Operand::Field(t.1.clone(), false)),
            _ => Err(self.operand_expected(self.at.saturating_sub(1))),
        }
    }

    // A group followed by an operator is a scalar operand, whereas
    // (a = 1 AND b = 2) starts a nested predicate with its own precedence.
    fn grouped_operand(&self) -> bool {
        let mut depth = 0;
        for (n, t) in self.tokens.iter().enumerate().skip(self.at) {
            match t.0 {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return self.tokens.get(n + 1).is_some_and(|t|
                            matches!(t.0, '<' | '>' | '=' | '+' | '-' | '*' | '/') ||
                            t.0 == 'w' && matches!(t.1.as_str(),"IS" | "LIKE" | "IN" | "NOT" | "BETWEEN"));
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn operand(&mut self, area: &str) -> Result<Operand, String> {
        if self.sym('{') {
            let (literal, value) = self.date_literal()?;
            return Ok(Operand::Date(literal, value));
        }
        let at = self.at;
        let tok = self.tokens.get(at).ok_or_else(|| self.operand_expected(at))?;
        // A point after a numeric token is a trailing token, not a
        // qualifier. Let the enclosing group report its own delimiter.
        let qualified = tok.0 != 'n' && self.tokens.get(at+1).is_some_and(|t| t.0 == '.');
        let after = at + if qualified {3} else {1};
        let next = self.tokens.get(after).map(|t| t.0);
        if tok.0 == 'w' && matches!(tok.1.as_str(), "KODEKS_WHERE_COND" | "KODEKS_DOCLIST") {
            return Err(self.operand_expected(at));
        }
        if tok.0 == '(' || matches!(next, Some('+' | '-' | '*' | '/' | '(')) {
            return self.where_operand(area);
        }
        // Do not allocate an expression program for the common indexed case.
        if qualified {
            return self.qualified_operand(area);
        }
        self.at += 1;
        self.operand_token(&self.tokens[at])
    }

    fn relation(&mut self, area: &str) -> Result<Predicate, String> {
        let lhs = self.operand(area)?;
        if self.kw("IS") {
            let negated = self.kw("NOT");
            if !self.kw("NULL") {
                return Err("SQL IS requires NULL or NOT NULL".into());
            }
            return Ok(match lhs {
                Operand::Pseudo => Predicate::PseudoNull(negated),
                Operand::Field(field, name_alias) => Predicate::IsNull { field, name_alias, negated },
                Operand::Invalid(operator, fields) => Predicate::InvalidOperand { operator, fields, literal: None },
                Operand::Function(fields) => Predicate::UnknownFunction {fields},
                _ => Predicate::ConstantCondition {
                    comparison: None, operator: if negated {"ISNOTNULL"} else {"ISNULL"},
                },
            });
        }
        let negated = self.kw("NOT");
        if self.kw("IN") {
            if !self.sym('(') {
                return Err("SQL IN requires a literal list".into());
            }
            let p = if self.tokens.get(self.at).is_some_and(|t| t.0 == 'w' && t.1.eq_ignore_ascii_case("SELECT")) {
                let Operand::Field(field, _) = lhs else {return Err(self.operand_expected(self.at))};
                let mut query = self.select()?;
                if query.projection.0.len() > 1 {
                    return Err(super::host::api_error(609, "Index out of range"));
                }
                if !matches!(query.projection.0.as_slice(), [Column::Oid] | [Column::Field(_)]) {
                    return Err("SQL IN subquery requires a single column".into());
                }
                // K5 binds a nested field by its result label. The identity
                // column retains its own type regardless of an AS label.
                let result_label = query.projection.label(0);
                if let ([Column::Field(name)], Some(label)) =
                    (query.projection.0.as_mut_slice(), result_label)
                {
                    if let Some(area) = self.schema.and_then(|s| s.area(&query.area)) {
                        super::sql_errors::field(area, name, self.source)?;
                        if !area.fields.values().any(|f| f.name == label) {
                            let end = self.source.char_indices().nth(label.chars().count())
                                .map_or(self.source.len(), |(at, _)| at);
                            return Err(super::sql_errors::unknown_at(self.source, &label, 0..end));
                        }
                    }
                    *name = label;
                }
                if !self.sym(')') {return Err("SQL IN subquery closing parenthesis missing".into());}
                Predicate::InQuery(field, Box::new(query), negated)
            } else {
                let mut items = Vec::new();
                loop {
                    if items.len() >= 10000 {return Err("SQL IN value limit".into());}
                    items.push(self.operand(area)?);
                    if !self.sym(',') {break;}
                }
                if !self.sym(')') {return Err(self.syntax_at(self.at, Issue::CloseParen));}
                if matches!(lhs, Operand::Invalid(..) | Operand::Function(_) | Operand::Pseudo | Operand::Field(_, true)) {
                    return Ok(lhs.invalid_list(items));
                }
                let mut values = Vec::with_capacity(items.len());
                for value in items {
                    let p = match (&lhs, &value) {
                        (Operand::Literal(..), Operand::Literal(..)) => Predicate::ConstantCondition {
                            comparison: None, operator: "Condition without fields",
                        },
                        _ => lhs.clone().comparison(Comparison::Eq,value)?,
                    };
                    values.push(p);
                }
                // Build a balanced tree so a bounded IN list cannot exhaust stack depth.
                fn combine(mut p: Vec<Predicate>) -> Predicate {
                    if p.len() == 1 {return p.pop().unwrap();}
                    let right = p.split_off(p.len() / 2);
                    Predicate::Or(Box::new(combine(p)), Box::new(combine(right)))
                }
                let field = match lhs {
                    Operand::Field(name, false) => Some(name),
                    _ => None,
                };
                return Ok(Predicate::InList {
                    field,
                    arms: Box::new(combine(values)),
                    negated,
                });
            };
            return Ok(if negated {Predicate::Not(Box::new(p))} else {p});
        }
        if self.kw("BETWEEN") {
            let lower = self.operand(area)?;
            if !self.kw("AND") {return Err("SQL BETWEEN requires AND".into());}
            let upper = self.operand(area)?;
            if matches!(lhs, Operand::Pseudo) {
                return Ok(lhs.invalid_list(vec![lower, upper]));
            }
            if matches!((&lhs,&lower,&upper),
                (Operand::Literal(..),Operand::Literal(..),Operand::Literal(..))) {
                return Ok(Predicate::ConstantCondition {comparison: None, operator: "BETWEEN"});
            }
            let lo = lhs.clone().comparison(Comparison::Ge,lower)?;
            let hi = lhs.comparison(Comparison::Le,upper)?;
            // Out-of-domain exact OID endpoints are constant predicates.
            if matches!(lo, Predicate::None | Predicate::All)
                || matches!(hi, Predicate::None | Predicate::All)
            {
                let p = Predicate::And(Box::new(lo), Box::new(hi));
                return Ok(if negated { Predicate::Not(Box::new(p)) } else { p });
            }
            return Ok(Predicate::Between(Box::new(lo),Box::new(hi),negated));
        }
        if self.kw("LIKE") {
            return lhs.like(self.operand(area)?,negated);
        }
        if negated {return Err("SQL comparison expected".into());}
        if self.tokens.get(self.at).is_some_and(|t|matches!(t.0,'='|'<'|'>')) {
            let op = self.comparison_operator()?;
            return lhs.comparison(op,self.operand(area)?);
        }
        match lhs {
            Operand::Invalid(operator, fields) => Ok(Predicate::InvalidOperand { operator, fields, literal: None }),
            Operand::Function(fields) => Ok(Predicate::UnknownFunction {fields}),
            _ if self.tokens.get(self.at).is_none_or(|t|
                t.0 == ')' || t.0 == 'w' && matches!(t.1.as_str(), "AND" | "OR" | "ORDER")
            ) => {
                let literal = lhs.location();
                let field = if let Operand::Field(name, false) = lhs {Some(name)} else {None};
                Ok(Predicate::Bare { field, literal })
            }
            Operand::Literal(t, _) if self.tokens.get(self.at).is_some_and(|v| matches!(v.0, 'n' | '.')) =>
                Ok(Predicate::Bare { field: None, literal: Some(t.literal(false)) }),
            _ => {
                if let Operand::Field(field, false) = &lhs {
                    self.check_column(area, field)?;
                }
                Err(self.syntax_at(self.at, Issue::EmptyName))
            }
        }
    }
    fn predicate(&mut self, area: &str) -> Result<Predicate, String> {
        let mut p = self.and(area)?;
        while self.kw("OR") {
            p = Predicate::Or(Box::new(p), Box::new(self.and(area)?));
        }
        Ok(p)
    }
    fn and(&mut self, area: &str) -> Result<Predicate, String> {
        let mut p = self.atom(area)?;
        while self.kw("AND") {
            p = Predicate::And(Box::new(p), Box::new(self.atom(area)?));
        }
        Ok(p)
    }
    fn atom(&mut self, area: &str) -> Result<Predicate, String> {
        self.depth += 1;
        if self.depth > 32 {
            return Err("SQL nesting limit".into());
        }
        let p = if self.kw("CONTAINS") {
            self.contains(area)?
        } else if self.kw("FREETEXT") {
            self.free_text()?
        } else if self.kw("HYPERLINKED") {
            self.hyperlink()?
        } else if self.kw("TRUE") || self.kw("FALSE") {
            Predicate::Boolean
        } else if self.kw("NOT") {
            match self.atom(area)? {
                Predicate::Not(inner) if !matches!(*inner, Predicate::InQuery(..)) => *inner,
                other => Predicate::Not(Box::new(other)),
            }
        } else if self.tokens.get(self.at).is_some_and(|t| t.0 == '(') && !self.grouped_operand() {
            let start = self.at;
            self.at += 1;
            let p = self.predicate(area)?;
            if !self.sym(')') { return Err(self.syntax_at(start, Issue::CloseParen)); }
            p
        } else {
            self.relation(area)?
        };
        self.depth -= 1;
        Ok(p)
    }
    fn literal_value(field: String, t: &Token, name_alias: bool, folded: Option<SqlNumber>) -> Result<Predicate, String> {
        Ok(if t.0 == 'n' && field == "OID" {
            Predicate::Link {
                field,
                // DB4 link fields also use signed DWORD sentinels, notably -1
                // for an unassigned basis in the native maintenance queries.
                oid: t.integer()?,
            }
        } else if t.0 == 'n' {
            Predicate::Compare {
                field, op: Comparison::Eq, value: t.1.clone(), literal: t.literal(name_alias), folded: folded.map(Box::new),
            }
        } else if t.0 == '\'' {
            Predicate::Text {
                field,
                value: t.1.clone(),
                literal: t.literal(name_alias),
                like: false,
                negated: false,
            }
        } else {
            return Err("SQL predicate requires a string literal or link OID".into());
        })
    }
    fn date_literal(&mut self) -> Result<(Literal, String), String> {
        let kind = if self.kw("d") {
            1
        } else if self.kw("ts") {
            12
        } else {
            return Err("SQL date/timestamp escape expected".into());
        };
        let t = self.tokens.get(self.at).ok_or("SQL date literal missing")?;
        if t.0 != '\'' {
            return Err("SQL date must be quoted".into());
        }
        let value = canonical_date(&t.1, kind)?;
        let mut literal = t.literal(false);
        literal.kind = if kind == 1 { LiteralType::Date } else { LiteralType::Timestamp };
        self.at += 1;
        if !self.sym('}') {
            return Err("SQL date escape closing brace missing".into());
        }
        Ok((literal, value))
    }
    fn scalar_comparison(
        field: String, op: Comparison, t: &Token, name_alias: bool, folded: Option<SqlNumber>,
    ) -> Result<Predicate, String> {
        if field == "OID" && t.0 == 'n' && !crate::settings::kodweb_sql()
            && t.1.parse::<u32>().is_err()
        {
            return t.exact_oid(op);
        }
        if matches!(op, Comparison::Eq | Comparison::Ne) {
            let p = Self::literal_value(field, t, name_alias, folded)?;
            return Ok(if op == Comparison::Ne {
                Predicate::Not(Box::new(p))
            } else {
                p
            });
        }
        if !matches!(t.0, '\'' | 'n') {
            return Err("SQL comparison literal expected".into());
        }
        let value = if t.0 == 'n' && field == "OID" { t.integer()?.to_string() } else { t.1.clone() };
        Ok(Predicate::Compare {
            field,
            op,
            value,
            literal: t.literal(name_alias),
            folded: folded.map(Box::new),
        })
    }
}
pub(super) fn tokenize(sql: &str) -> Result<Vec<Token>, String> {
    if sql.len() > 16384 {
        return Err("SQL statement limit".into());
    }
    let compatible = crate::settings::kodweb_sql();
    let mut chars = sql.char_indices().peekable();
    let mut tokens: Vec<Token> = Vec::new();
    let mut parentheses = 0usize;
    while let Some((at,c)) = chars.next() {
        if c.is_whitespace() {
            if tokens.last().is_some_and(|t| matches!(t.0, '<' | '>')) {
                while chars.next_if(|(_,c)| c.is_whitespace()).is_some() {}
                if let Some(&(next, '=' | '>')) = chars.peek() {
                    return Err(super::sql_errors::syntax(sql,next..next+1,Issue::MissingOperator));
                }
            }
            continue;
        }
        let token = if c == '\'' || c == '"' {
            let mut s = String::new();
            loop {
                match chars.next() {
                    // An unfinished identifier consumes the rest of the
                    // statement. An unfinished string is error 609.
                    None if c == '"' => break,
                    None => return Err("unterminated SQL quote".into()),
                    Some((_,v)) if v == c => {
                        if chars.next_if(|&(_,next)| next == c).is_none() {break;}
                        s.push(c);
                    }
                    Some((_,v)) => s.push(v),
                }
            }
            Token::at(c,s,at,chars.peek().map_or(sql.len(),|p|p.0))
        } else if !c.is_ascii_digit() && !"*.=;(),<>{}+-/?%&|".contains(c) {
            // The lexer treats a sign following a non-initial E/e as part
            // of the same word, even inside an unquoted identifier. Characters
            // outside the SQL punctuation set belong to an identifier. The
            // parser distinguishes an unknown name from a misplaced operator.
            let mut exponent = false;
            while let Some(&(_, ch)) = chars.peek() {
                if ch.is_whitespace() || "\"'*.=;(),<>{}/?%&|".contains(ch)
                    || (!exponent && matches!(ch, '+' | '-'))
                {
                    break;
                }
                exponent = matches!(ch, 'e' | 'E');
                chars.next();
            }
            let end = chars.peek().map_or(sql.len(),|p|p.0);
            Token::at('w',sql[at..end].into(),at,end)
        } else if c.is_ascii_digit() || c == '-'
            && chars.peek().is_some_and(|(_, d)| d.is_ascii_digit() || *d == '.')
            && (compatible || tokens.last().is_none_or(|t| !matches!(t.0, 'n' | ')' | '"')))
        {
            // Native signed tokens stop at a point. In exact mode keep a
            // signed fraction intact, and distinguish the binary minus
            // following a numeric operand even without surrounding spaces.
            let mut point = c != '-' || !compatible;
            let mut exponent_sign = false;
            let mut invalid = false;
            while let Some(&(_,v)) = chars.peek() {
                match v {
                    '.' if !point => break,
                    '+' | '-' if !exponent_sign => break,
                    'e' | 'E' | '.' | '+' | '-' => point = false,
                    '0'..='9' => {}
                    v if v.is_whitespace() || "\"%&'()*,/;<=>?|{}".contains(v) => break,
                    _ => invalid = true,
                }
                exponent_sign = matches!(v,'e'|'E');
                chars.next();
            }
            let end = chars.peek().map_or(sql.len(),|p|p.0);
            if invalid {
                return Err(super::sql_errors::syntax(sql,at..end,Issue::InvalidDigit));
            }
            Token::at('n',sql[at..end].into(),at,end)
        } else {
            // Alternative comparison spellings require adjacent characters.
            if c == '=' && chars.peek().is_some_and(|(_,v)| matches!(v, '<' | '>')) {
                let (_,direction) = chars.next().unwrap();
                tokens.push(Token::at(direction,direction.to_string(),at,at+1));
                Token::at('=',"=".into(),at+1,at+2)
            } else {
                if c == '(' {
                    parentheses += 1;
                } else if c == ')' {
                    // An unmatched closing parenthesis ends a complete
                    // query, but still diagnoses an incomplete projection.
                    if parentheses == 0 {
                        if tokens.iter().any(|t| t.0=='w' && t.1=="FROM") {break;}
                    } else {parentheses -= 1;}
                }
                Token::at(c,c.to_string(),at,at+c.len_utf8())
            }
        };
        tokens.push(token);
        if tokens.len() > 4096 {return Err("SQL token limit".into());}
    }
    Ok(tokens)
}
pub fn parse(sql: &str) -> Result<Select, String> {
    parse_tokens(tokenize(sql)?, sql, None)
}

pub(super) fn parse_tokens(
    tokens: Vec<Token>, sql: &str, schema: Option<&crate::db::schema::Schema>,
) -> Result<Select, String> {
    let mut p = Parser::new(sql, tokens);
    p.schema = schema;
    let query = p.select()?;
    p.finish()?;
    Ok(query)
}

/// The tokens still point into the caller's SQL, even after a join has
/// separated the local predicates and stripped outer table qualifiers.
pub(super) fn local_predicate(sql: &str, tokens: Vec<Token>, area: &str) -> Result<Predicate, String> {
    let mut p = Parser::new(sql, tokens);
    let predicate = p.predicate(area)?;
    p.finish()?;
    Ok(predicate)
}

pub(super) fn join_order(
    sql: &str, tokens: &[Token], mut bind: impl FnMut(OrderItem) -> Result<(), String>,
) -> Result<(), String> {
    let mut p = Parser::new(sql, tokens.to_vec());
    p.ordering(|_, item| bind(item))?;
    p.finish()
}

impl<'a> Parser<'a> {
    fn new(source: &'a str, tokens: Vec<Token>) -> Self {
        Self { source, schema: None, tokens, at: 0, depth: 0, table_alias: None }
    }

    fn finish(&self) -> Result<(), String> {
        if self.at == self.tokens.len() {
            return Ok(());
        }
        // Native SELECT ends after its order keys. An unexpected token here
        // is a prepare-time syntax error, including GROUP, HAVING and LIMIT.
        Err(self.syntax_at(self.at, Issue::EmptyName))
    }

    // Grouping a bare result column does not turn it into a scalar
    // expression. The distinction matters for native types, repeated
    // fields, result labels and getters by name. Only remove parentheses
    // which enclose the entire column, never a subexpression of it.
    fn projected_column(&mut self, qualifiers: &mut Vec<usize>) -> Result<Column, String> {
        let start = self.at;
        let saved = qualifiers.len();
        while self.sym('(') {
            if self.depth + self.at - start > 32 {
                return Err("SQL nesting limit".into());
            }
        }
        let groups = self.at - start;
        if groups == 0 {
            return self.column(qualifiers);
        }
        if !self.is_expression() && self.tokens.get(self.at).is_some_and(|t| {
            t.is_identifier() || (t.0 == 'w' && matches!(t.1.as_str(),
                "OID" | "OBJECT" | "KODEKS_NAME" | "FREETEXT_RANK" | "ANNOTATION"))
        }) {
            if let Ok(column) = self.column(qualifiers) {
                if (0..groups).all(|_| self.sym(')'))
                    && self.tokens.get(self.at).is_none_or(|t| t.0 == ','
                        || t.0 == 'w' && matches!(t.1.as_str(), "AS" | "FROM"))
                {
                    return Ok(column);
                }
            }
        }
        self.at = start;
        qualifiers.truncate(saved);
        Ok(Column::Expression(self.expression(qualifiers)?))
    }

    fn column(&mut self, qualifiers: &mut Vec<usize>) -> Result<Column, String> {
        let p = self;
        Ok(if p.is_expression() {
            Column::Expression(p.expression(qualifiers)?)
        } else if p.kw("ANNOTATION") {
            if !p.sym('(') {
                return Err("SQL ANNOTATION requires parentheses".into());
            }
            if !p.kw("OBJECT") {
                p.id()?;
                if !p.sym('.') || !p.kw("OBJECT") {
                    return Err("SQL ANNOTATION requires OBJECT".into());
                }
                qualifiers.push(p.at - 3);
            }
            if !p.sym(')') {
                return Err("SQL ANNOTATION closing parenthesis expected".into());
            }
            Column::Annotation
        } else if p.kw("OBJECT") {
            Column::Object
        } else if p.kw("OID") {
            Column::Oid
        } else if p.kw("KODEKS_NAME") {
            Column::Name
        } else if p.kw("FREETEXT_RANK") {
            Column::FreeTextRank
        } else {
            let name = p.id()?;
            if p.sym('.') {
                qualifiers.push(p.at - 2);
                if p.kw("OID") {
                    Column::Oid
                } else if p.kw("OBJECT") {
                    Column::Object
                } else {
                    Column::Field(p.projection_field()?)
                }
            } else {
                Column::Field(name)
            }
        })
    }

    // The table has already been bound when a native SELECT validates its
    // column list. Even if a separator or an alias is malformed, the first
    // missing field takes precedence over a later punctuation error.
    fn check_projection_prefix(&self, columns: &[Column]) -> Result<(), String> {
        let Some(schema) = self.schema else { return Ok(()); };
        let table = self.tokens[self.at..].windows(2)
            .take_while(|w| w[0].0 != ')')
            .find(|w| w[0].0 == 'w' && w[0].1 == "FROM");
        if let Some(area) = table.and_then(|w| schema.area(&w[1].1)) {
            for column in columns {
                if let Column::Field(name) = column {
                    super::sql_errors::field(area, name, self.source)?;
                }
            }
        }
        Ok(())
    }

    fn select(&mut self) -> Result<Select, String> {
        let p = self;
        if !p.kw("SELECT") {
            return Err(p.syntax_at(p.at, Issue::Statement));
        }
        let distinct = !p.kw("ALL") && p.kw("DISTINCT");
        let mut projection = Projection::new(Vec::new());
        // Keep the original tokens until FROM and its alias are known.
        let mut qualifiers = Vec::new();
        if p.sym('*') {
            // A leading star selects the schema. The remaining projection
            // tokens up to FROM are not parsed as separate columns.
            while p.at < p.tokens.len() && !p.tokens.get(p.at).is_some_and(|t|t.0=='w' && t.1=="FROM") {
                p.at+=1;
            }
            projection.0.push(Column::All);
        } else { loop {
            if projection.0.len() >= MAX_COLUMNS {
                return Err("SQL column limit".into());
            }
            if let Some(t)=p.tokens.get(p.at) {
                if t.0 == 'w' && t.1 == "SELECT" {
                    let start = t.span().start;
                    return Err(super::sql_errors::syntax(p.source, start..start, Issue::MissingFrom));
                }
                if t.0 == 'w' && t.1 == "FROM"
                    && p.tokens.get(p.at + 1).is_some_and(|next| next.0 == 'w' && next.1 == "FROM")
                {
                    return Err(p.syntax_at(p.at + 1, Issue::MissingTable));
                }
                if t.0=='"' && t.1.is_empty(){return Err(p.syntax_at(p.at, Issue::EmptyName));}
                if !matches!(t.0,'w'|'"'|'\''|'n'|'?'|'(') ||
                    t.0=='w' && matches!(t.1.as_str(), "FROM"|"AS"|"WHERE"|"ORDER"|"NULL"|"IN"|"IS"|"AND"|"OR"|"BETWEEN"|"LIKE") {
                    return Err(p.operand_expected(p.at));
                }
            } else {
                return Err(p.syntax_at(p.at, Issue::MissingFrom));
            }
            projection.0.push(p.projected_column(&mut qualifiers)?);
            match p.alias(true) {
                Ok(Some(label)) => projection.set_label(projection.0.len() - 1, label),
                Ok(None) => {}
                Err(error) => {
                    p.check_projection_prefix(&projection.0)?;
                    return Err(error);
                }
            }
            if !p.sym(',') {
                break;
            }
        } }
        if !p.kw("FROM") {
            if !p.tokens[p.at..].iter().any(|t| t.0 == 'w' && t.1=="FROM") {
                return Err(p.syntax_at(p.tokens.len(), Issue::MissingFrom));
            }
            p.check_projection_prefix(&projection.0)?;
            return Err(p.syntax_at(p.at, Issue::InvalidList));
        }
        if p.tokens.get(p.at).is_none_or(|t| t.0=='w' && matches!(t.1.as_str(), "FROM"|"WHERE"|"ORDER")) {
            return Err(p.syntax_at(p.at, Issue::MissingTable));
        }
        let area = p.id()?;
        // A table alias supplements the actual name. A nested SELECT gets
        // its own qualifier and restores the outer scope when it finishes.
        let table_alias = p.alias(false)?;
        let outer_alias = std::mem::replace(&mut p.table_alias, table_alias);
        for index in qualifiers {
            let name = &p.tokens[index].1;
            let column = &p.tokens[index + 2];
            if column.0 == 'w' && matches!(column.1.as_str(), "KODEKS_NAME" | "FREETEXT_RANK") {
                return Err(super::sql_errors::unknown_qualifier(p.source, ".", None));
            }
            if !p.matches_area(name, &area) {
                let field = (column.0 == '"' || !matches!(column.1.as_str(), "OID" | "OBJECT"))
                    .then_some(column.1.as_str());
                return Err(super::sql_errors::unknown_qualifier(p.source, name, field));
            }
        }
        let predicate = if p.kw("WHERE") {
            if p.at >= p.tokens.len() { return Err(p.operand_expected(p.at)); }
            p.predicate(&area)?
        } else {
            Predicate::All
        };
        let mut order = Vec::new();
        let mut order_kinds = Vec::new();
        p.ordering(|p, item| {
            if item.qualifier.as_ref().is_some_and(|name| !p.matches_area(name, &area)) {
                return Err(super::host::api_error(102, ""));
            }
            if item.kind == OrderKind::Field
                && p.schema.and_then(|s| s.area(&area))
                    .is_some_and(|a| !a.fields.values().any(|f| f.name == item.field))
            {
                return Err(super::sql_errors::unknown_at(p.source, &item.field, item.span));
            }
            order.push((item.field, item.descending));
            order_kinds.push(item.kind);
            Ok(())
        })?;

        p.table_alias = outer_alias;
        Ok(Select {
            area,
            projection,
            distinct,
            predicate,
            order,
            order_kinds,
        })
    }
}

#[path = "sql_text_equal.rs"]
mod text_equal;
pub use text_equal::ExactText;

#[derive(Clone, Debug)]
pub enum Matcher {
    Contains(field_contains::Pattern),
    Exact(ExactText),
    Like {
        residual: regex::Regex,
        indexed: regex::Regex,
        requires_index: bool,
    },
}
impl Matcher {
    pub fn requires_index_semantics(&self) -> bool {
        matches!(
            self,
            Self::Like {
                requires_index: true,
                ..
            }
        )
    }
    pub fn is_match(&self, text: &str) -> bool {
        match self {
            Self::Contains(pattern) => pattern.matches(text),
            // Equality folds case. Native LIKE has distinct index-mask and
            // residual comparisons (notably for lowercase ё).
            Self::Exact(value) => value.matches(text),
            Self::Like { residual, .. } => residual.is_match(text),
        }
    }
    pub fn is_index_match(&self, text: &str) -> bool {
        match self {
            Self::Like { indexed, .. } => indexed.is_match(text),
            _ => self.is_match(text),
        }
    }
}
pub fn matcher(value: &str, like: bool) -> Result<Matcher, String> {
    if !like {
        return Ok(Matcher::Exact(ExactText::new(value)));
    }
    if value.len() > 4096 {
        return Err("SQL LIKE pattern limit".into());
    }
    // The native LIKE mask folds the main Cyrillic alphabet, but leaves
    // lowercase ё unchanged while the field is uppercased. Equality uses
    // a separate comparison. Verified with ё, Ё, е and ? on the original.
    let mask = value
        .chars()
        .flat_map(|c| {
            if c == 'ё' {
                vec![c]
            } else {
                c.to_uppercase().collect()
            }
        })
        .collect::<String>();
    let pattern = format!(
        "^{}$",
        regex::escape(&mask)
            .replace("\\*", ".*")
            .replace("\\?", ".")
    );
    let indexed = regex::RegexBuilder::new(&pattern)
        .dot_matches_new_line(true)
        .size_limit(1024 * 1024)
        .build()
        .map_err(|e| e.to_string())?;
    let residual = regex::RegexBuilder::new(&format!(
        "^{}$",
        regex::escape(value)
            .replace("\\*", ".*")
            .replace("\\?", ".")
    ))
    .case_insensitive(true)
    .dot_matches_new_line(true)
    .size_limit(1024 * 1024)
    .build()
    .map_err(|e| e.to_string())?;
    Ok(Matcher::Like {
        residual,
        indexed,
        requires_index: value.contains('ё'),
    })
}
