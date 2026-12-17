//! Parsed, bounded read-only SELECT subset. Never accepts an unparsed suffix.
use super::host::{Column, Projection};
use std::sync::Arc;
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
#[derive(Clone, Debug)]
pub enum Predicate {
    None,
    // K5 accepts standalone logical literals at prepare time but does
    // not evaluate them as ordinary row predicates.
    Boolean,
    // K5 parses a comparison with no field but cannot use it as a search
    // condition. A simple equality/range fails during optimization; other
    // forms (including <> and prefix NOT) fail when opening the cursor.
    ConstantCondition { comparison: Option<Comparison> },
    Contains(String),
    FieldContains {field: String, text: String, name_alias: bool},
    FreeText(String),
    // Function syntax and referenced fields bind during prepare. K5 reports
    // an unknown scalar function at execution (even with an empty result).
    UnknownFunction { name: String, fields: Vec<String> },
    Compare {
        field: String,
        op: Comparison,
        value: String,
        kind: Option<u16>,
    },
    InQuery(String, Box<Select>),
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
    if let F::Decimal(bytes) = &f.value {
        return super::runtime::decimal::Decimal::from_native(bytes)
            .and_then(|a| a.cmp(super::runtime::decimal::Decimal::parse(value)?))
            .is_ok_and(|c| op.accepts(c));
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
    fn contains_like(&self) -> bool {
        match self {
            Self::Text { like, .. } => *like,
            Self::And(a, b) | Self::Or(a, b) => a.contains_like() || b.contains_like(),
            Self::Not(p) => p.contains_like(),
            _ => false,
        }
    }
    pub fn has_context(&self) -> bool {
        match self {
            Self::Contains(_) | Self::FreeText(_) => true,
            Self::And(a, b) | Self::Or(a, b) => a.has_context() || b.has_context(),
            Self::Not(p) => p.has_context(),
            _ => false,
        }
    }
    pub fn without_context(&self) -> Self {
        match self {
            Self::Contains(_) | Self::FreeText(_) => Self::All,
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
        query: &dyn Fn(&str, bool) -> Result<Vec<u32>, String>,
    ) -> Result<Self, String> {
        Ok(match self {
            Self::Contains(s) if s.is_empty() => Self::None,
            Self::Contains(s) => Self::oid_set("OID", &query(s, false)?),
            Self::FreeText(s) => Self::oid_set("OID", &query(s, true)?),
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
        query: &dyn Fn(&str, &Select) -> Result<Vec<u32>, String>,
    ) -> Result<Self, String> {
        Ok(match self {
            Self::InQuery(field, nested) => {
                let mut ids = query(field, nested)?;
                ids.sort_unstable();
                ids.dedup();
                if ids.len() > MAX_SQL_ROWS {
                    return Err("SQL subquery row limit".into());
                }
                Self::oid_set(field, &ids)
            }
            Self::And(a, b) => Self::And(Box::new(a.resolve(query)?), Box::new(b.resolve(query)?)),
            Self::Or(a, b) => Self::Or(Box::new(a.resolve(query)?), Box::new(b.resolve(query)?)),
            Self::Not(p) => Self::Not(Box::new(p.resolve(query)?)),
            p => p.clone(),
        })
    }
    pub fn bind(&self, area: &crate::db::schema::Area) -> Result<BoundPredicate, String> {
        self.bind_in(area, None)
    }
    pub(crate) fn bind_in(&self, area: &crate::db::schema::Area, root: Option<&std::path::Path>) -> Result<BoundPredicate, String> {
        Ok(match self {
            Self::Boolean => return Err(super::host::api_error(600, "")),
            Self::ConstantCondition { .. } => return Err("SQL comparison type mismatch for constant".into()),
            Self::Not(p) if matches!(p.as_ref(), Self::IsNull { .. }) =>
                return Err("SQL comparison type mismatch for NOT IS NULL".into()),
            Self::Or(a,b) if matches!(**a, Self::Boolean) != matches!(**b, Self::Boolean) =>
                return Err("SQL comparison type mismatch for OR".into()),
            Self::UnknownFunction {name, ..} => return Err(super::host::api_error(668,
                &format!("Ошибка выполнения SQL HY000 \nНеизвестная функция: {name}"))),
            Self::FieldContains {field,text,name_alias} => {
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
            Self::Contains(_) | Self::FreeText(_) => {
                return Err("context search must be resolved before binding".into())
            }
            Self::Compare {
                field,
                op,
                value,
                kind,
            } => {
                if field.eq_ignore_ascii_case("OID") {
                    if kind.is_some() { return Err("SQL OID comparison requires an integer".into()); }
                    let value: u32 = value.parse().map_err(|_| "SQL OID literal invalid")?;
                    return Ok(match op {
                        Comparison::Eq => BoundPredicate::Oid(value),
                        Comparison::Ne => BoundPredicate::Not(Box::new(BoundPredicate::Oid(value))),
                        Comparison::Ge => BoundPredicate::oid_range(value, u32::MAX),
                        Comparison::Le => BoundPredicate::oid_range(0, value),
                        Comparison::Gt => value.checked_add(1).map_or(BoundPredicate::None, |lo| BoundPredicate::oid_range(lo, u32::MAX)),
                        Comparison::Lt => value.checked_sub(1).map_or(BoundPredicate::None, |hi| BoundPredicate::oid_range(0, hi)),
                    });
                }
                let f = area
                    .fields
                    .values()
                    .find(|f| f.name == *field)
                    .ok_or_else(|| format!("SQL field {field} absent"))?;
                if !matches!(f.kind, 1 | 2 | 3 | 12 | 13)
                    || kind.is_some_and(|k| k != f.kind && !(k == 1 && f.kind == 12))
                {
                    return Err(format!(
                        "SQL comparison type mismatch for {field}: field={}, literal={kind:?}",
                        f.kind
                    ));
                }
                // K5 permits a DATE literal for a Timestamp field, at
                // midnight. The reverse conversion (Timestamp to DATE) fails.
                let value = if f.kind == 12 && *kind == Some(1) {
                    format!("{value} 00:00:00.000")
                } else { value.clone() };
                BoundPredicate::Compare {
                    attribute: f.id,
                    kind: f.kind,
                    op: *op,
                    value: value.clone(),
                }
            }
            Self::InQuery(..) => return Err("SQL subquery must be resolved before binding".into()),
            Self::Not(p) if p.contains_like() => return Err("SQL comparison type mismatch for NOT LIKE".into()),
            Self::Not(p) => {
                let inner = p.bind_in(area, root)?;
                // K5 treats a prefix NOT on a text range as a type error at
                // execute(), but the infix form "field NOT BETWEEN" works.
                if matches!(inner, BoundPredicate::Between { kind: 2, .. }) {
                    return Err("SQL comparison type mismatch for NOT BETWEEN".into());
                }
                BoundPredicate::Not(Box::new(inner))
            }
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
                let a = a.bind_in(area, root)?;
                let b = b.bind_in(area, root)?;
                let range = |value| if *negated {
                    BoundPredicate::Not(Box::new(value))
                } else { value };
                if a.oid_interval().is_some() && b.oid_interval().is_some() {
                    return Ok(range(BoundPredicate::and(a, b)));
                }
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
                range(BoundPredicate::Between {
                    attribute,
                    kind,
                    lower,
                    upper,
                })
            }
            Self::Or(a, b) => BoundPredicate::Or(Box::new(a.bind_in(area, root)?), Box::new(b.bind_in(area, root)?)),
            Self::Text { field, value, like, negated } => {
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
pub(super) struct Token(pub char, pub String);
impl Token {
    pub(super) fn alias_name(&self) -> Result<String, String> {
        if self.0 == '"' || (self.0 == 'w' && !matches!(
            self.1.as_str(), "OID" | "OBJECT" | "KODEKS_NAME" | "FREETEXT_RANK" |
            "FROM" | "WHERE" | "SELECT" | "AS" | "ORDER" | "BY" | "ALL" | "DISTINCT"
        )) {
            Ok(self.1.clone())
        } else {
            Err("SQL identifier expected".into())
        }
    }
}
struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    table_alias: Option<String>,
}
impl Parser {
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
    fn alias(&mut self) -> Result<Option<String>, String> {
        if !self.kw("AS") {
            return Ok(None);
        }
        let name = self.tokens.get(self.at).ok_or("SQL identifier missing")?.alias_name()?;
        self.at += 1;
        Ok(Some(name))
    }
    fn matches_area(&self, name: &str, area: &str) -> bool {
        name == area || self.table_alias.as_deref() == Some(name)
    }
    fn field_name(&mut self, area: &str) -> Result<String, String> {
        let mut field = self.id()?;
        if self.sym('.') {
            if !self.matches_area(&field, area) { return Err("SQL qualifier does not match FROM".into()); }
            field = self.id()?;
            // A qualified KODEKS_NAME is accepted inside CONTAINS, but
            // rejected at prepare time in a scalar predicate.
            if self.is_name_alias() { return Err(super::host::api_error(102, "")); }
        }
        if field == "OID" && self.tokens[self.at - 1].0 == '"' {
            return Err("SQL identifier expected".into());
        }
        Ok(field)
    }
    fn is_name_alias(&self) -> bool {
        matches!(&self.tokens[self.at - 1], Token('w', word) if word == "KODEKS_NAME")
    }
    fn mask(field: String, name_alias: bool, token: &Token, negated: bool) -> Result<Predicate, String> {
        if token.0 != '\'' {
            return Err("SQL predicate requires a string literal or link OID".into());
        }
        // The unquoted pseudo-field is a context query on the primary
        // attribute. Quoted and ordinary column names use the entire value.
        if name_alias {
            Ok(Predicate::FieldContains { field, text: token.1.clone(), name_alias })
        } else {
            Ok(Predicate::Text { field, value: token.1.clone(), like: true, negated })
        }
    }
    fn comparison_operator(&mut self) -> Result<Comparison, String> {
        if self.tokens.get(self.at).is_some_and(|t| "+-*/".contains(t.0)) {
            return Err("SQL arithmetic comparison is not implemented".into());
        }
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
    fn function_argument(&mut self, area: &str, fields: &mut Vec<String>) -> Result<(), String> {
        self.function_operand(area, fields)?;
        while self.tokens.get(self.at).is_some_and(|t| "+-*/".contains(t.0)) {
            self.at += 1;
            self.function_operand(area, fields)?;
        }
        Ok(())
    }
    fn function_operand(&mut self, area: &str, fields: &mut Vec<String>) -> Result<(), String> {
        if self.sym('(') {
            self.depth += 1;
            if self.depth > 32 { return Err("SQL nesting limit".into()); }
            self.function_argument(area, fields)?;
            self.depth -= 1;
            if !self.sym(')') { return Err("SQL closing parenthesis missing".into()); }
            return Ok(());
        }
        if self.tokens.get(self.at).is_some_and(|t| matches!(t.0, 'n' | '\'')) {
            self.at += 1;
            return Ok(());
        }
        let name = self.field_name(area)?;
        if self.sym('(') { self.function_arguments(area, fields) }
        else { fields.push(name); Ok(()) }
    }
    fn function_arguments(&mut self, area: &str, fields: &mut Vec<String>) -> Result<(), String> {
        let start = fields.len();
        self.depth += 1;
        if self.depth > 32 { return Err("SQL nesting limit".into()); }
        if !self.sym(')') {
            loop {
                self.function_argument(area, fields)?;
                if !self.sym(',') { break; }
            }
            if !self.sym(')') { return Err("SQL closing parenthesis missing".into()); }
        }
        self.depth -= 1;
        if fields.len() == start {
            return Err(super::host::api_error(668, "Ошибка выполнения SQL HY000 \nОбщая ошибка: Optimize"));
        }
        Ok(())
    }
    fn function_predicate(&mut self, name: String, area: &str) -> Result<Predicate, String> {
        let mut fields = Vec::new();
        self.function_arguments(area, &mut fields)?;
        if self.kw("IS") {
            self.kw("NOT");
            if !self.kw("NULL") { return Err("SQL IS requires NULL or NOT NULL".into()); }
        } else if self.tokens.get(self.at).is_some_and(|t| "=<>".contains(t.0)) {
            self.comparison_operator()?;
            self.function_argument(area, &mut fields)?;
        }
        if fields.is_empty() {
            return Err(super::host::api_error(668, "Ошибка выполнения SQL HY000 \nОбщая ошибка: Optimize"));
        }
        Ok(Predicate::UnknownFunction {name, fields})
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
            if !self.sym('(') {
                return Err("CONTAINS requires parentheses".into());
            }
            let mut name_alias = false;
            let field=if self.sym('*'){None}else{
                name_alias = self.tokens.get(self.at).is_some_and(|t| t.0 == 'w' && t.1 == "KODEKS_NAME");
                let first=self.id()?;
                if self.sym('.') {
                    if !self.matches_area(&first, area) { return Err("CONTAINS area mismatch".into()); }
                    name_alias = self.tokens.get(self.at).is_some_and(|t| t.0 == 'w' && t.1 == "KODEKS_NAME");
                    if self.sym('*'){None}else{Some(self.id()?)}
                }else{Some(first)}
            };
            if !self.sym(',') {
                return Err("CONTAINS query missing".into());
            }
            let t = self.tokens.get(self.at).ok_or("CONTAINS text missing")?;
            if t.0 != '\'' {
                return Err("CONTAINS expects a string".into());
            }
            let text = t.1.clone();
            self.at += 1;
            if !self.sym(')') {
                return Err("CONTAINS closing parenthesis missing".into());
            }
            if let Some(field)=field {Predicate::FieldContains{field,text,name_alias}}else{Predicate::Contains(text)}
        } else if self.kw("FREETEXT") {
            if !self.sym('(') {
                return Err("FREETEXT requires parentheses".into());
            }
            let t = self.tokens.get(self.at).ok_or("FREETEXT text missing")?;
            if t.0 != '\'' {
                return Err("FREETEXT expects a string".into());
            }
            let text = t.1.clone();
            self.at += 1;
            if !self.sym(')') {
                return Err("FREETEXT closing parenthesis missing".into());
            }
            Predicate::FreeText(text)
        } else if self.kw("TRUE") || self.kw("FALSE") {
            Predicate::Boolean
        } else if self.kw("NOT") {
            Predicate::Not(Box::new(self.atom(area)?))
        } else if self.sym('(') {
            let p = self.predicate(area)?;
            if !self.sym(')') {
                return Err("SQL closing parenthesis missing".into());
            }
            p
        } else if self.sym('{') {
            let (kind, value) = self.date_literal()?;
            let op = self.comparison_operator()?.reversed();
            let field = self.field_name(area)?;
            Predicate::Compare { field, op, value, kind: Some(kind) }
        } else if self.tokens.get(self.at).is_some_and(|t| matches!(t.0, 'n' | '\'')) {
            if let Some(condition) = self.constant_condition()? {
                self.depth -= 1;
                return Ok(condition);
            }
            let literal = self.tokens[self.at].clone();
            self.at += 1;
            let negated = self.kw("NOT");
            if self.kw("LIKE") {
                let field = self.field_name(area)?;
                self.depth -= 1;
                return Self::mask(field, self.is_name_alias(), &literal, negated);
            }
            if negated { return Err("SQL comparison expected".into()); }
            let op = self.comparison_operator()?.reversed();
            let field = self.field_name(area)?;
            if self.sym('(') {
                let p = self.function_predicate(field, area)?;
                self.depth -= 1;
                return Ok(p);
            }
            if self.is_name_alias() && literal.0 == '\'' {
                self.depth -= 1;
                return Self::mask(field, true, &literal, false);
            }
            // Normalize literal < column to column > literal before binding,
            // retaining the same index and value-type checks in both orders.
            Self::scalar_comparison(field, op, &literal)?
        } else {
            let field = self.field_name(area)?;
            let name_alias = self.is_name_alias();
            if self.sym('(') {
                let p = self.function_predicate(field, area)?;
                self.depth -= 1;
                return Ok(p);
            }
            if self.kw("IS") {
                let negated = self.kw("NOT");
                if !self.kw("NULL") {
                    return Err("SQL IS requires NULL or NOT NULL".into());
                }
                self.depth -= 1;
                return Ok(Predicate::IsNull { field, name_alias, negated });
            }
            let negated = self.kw("NOT");
            if self.kw("IN") {
                if !self.sym('(') {
                    return Err("SQL IN requires a literal list".into());
                }
                if self
                    .tokens
                    .get(self.at)
                    .is_some_and(|t| t.0 == 'w' && t.1.eq_ignore_ascii_case("SELECT"))
                {
                    let query = self.select()?;
                    if query.projection.0.len() > 1 {
                        return Err(super::host::api_error(609, "Index out of range"));
                    }
                    if !matches!(
                        query.projection.0.as_slice(),
                        [Column::Oid] | [Column::Field(_)]
                    ) {
                        return Err("SQL IN subquery requires a single OID/link column".into());
                    }
                    if !self.sym(')') {
                        return Err("SQL IN subquery closing parenthesis missing".into());
                    }
                    self.depth -= 1;
                    let p = Predicate::InQuery(field, Box::new(query));
                    return Ok(if negated {
                        Predicate::Not(Box::new(p))
                    } else {
                        p
                    });
                }
                let mut values = Vec::new();
                loop {
                    if values.len() >= 10000 {
                        return Err("SQL IN value limit".into());
                    }
                    let t = self.tokens.get(self.at).ok_or("SQL literal missing")?;
                    self.at += 1;
                    values.push(Self::literal_value(field.clone(), t)?);
                    if !self.sym(',') {
                        break;
                    }
                }
                if !self.sym(')') {
                    return Err("SQL IN closing parenthesis missing".into());
                }
                // Build a balanced tree so a bounded IN list cannot exhaust stack depth.
                fn combine(mut p: Vec<Predicate>) -> Predicate {
                    if p.len() == 1 {
                        return p.pop().unwrap();
                    }
                    let right = p.split_off(p.len() / 2);
                    Predicate::Or(Box::new(combine(p)), Box::new(combine(right)))
                }
                self.depth -= 1;
                let p = combine(values);
                return Ok(if negated {
                    Predicate::Not(Box::new(p))
                } else {
                    p
                });
            }
            if self.kw("BETWEEN") {
                let lower = self.comparison_literal(field.clone(), Comparison::Ge, area)?;
                if !self.kw("AND") {
                    return Err("SQL BETWEEN requires AND".into());
                }
                let upper = self.comparison_literal(field, Comparison::Le, area)?;
                self.depth -= 1;
                return Ok(Predicate::Between(Box::new(lower), Box::new(upper), negated));
            }
            if self.kw("LIKE") {
                let token = self.tokens.get(self.at).ok_or("SQL literal missing")?;
                self.at += 1;
                Self::mask(field, name_alias, token, negated)?
            } else {
                if negated { return Err("SQL comparison expected".into()); }
                let op = self.comparison_operator()?;
                if name_alias && self.tokens.get(self.at).is_some_and(|t| t.0 == '\'') {
                    self.at += 1;
                    self.depth -= 1;
                    return Self::mask(field, true, &self.tokens[self.at - 1], false);
                }
                self.comparison_literal(field, op, area)?
            }
        };
        self.depth -= 1;
        Ok(p)
    }
    fn literal_value(field: String, t: &Token) -> Result<Predicate, String> {
        Ok(if t.0 == 'n' {
            Predicate::Link {
                field,
                // DB4 link fields also use signed DWORD sentinels, notably -1
                // for an unassigned basis in the native maintenance queries.
                oid: {
                    let n: i64 = t.1.parse().map_err(|_| "SQL link integer invalid")?;
                    if !(i32::MIN as i64..=u32::MAX as i64).contains(&n) {
                        return Err("SQL link integer outside DWORD range".into());
                    }
                    n as u32
                },
            }
        } else if t.0 == '\'' {
            Predicate::Text {
                field,
                value: t.1.clone(),
                like: false,
                negated: false,
            }
        } else {
            return Err("SQL predicate requires a string literal or link OID".into());
        })
    }
    fn date_literal(&mut self) -> Result<(u16, String), String> {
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
        self.at += 1;
        if !self.sym('}') {
            return Err("SQL date escape closing brace missing".into());
        }
        Ok((kind, value))
    }
    fn comparison_literal(&mut self, field: String, op: Comparison, area: &str) -> Result<Predicate, String> {
        if self.sym('{') {
            let (kind, value) = self.date_literal()?;
            return Ok(Predicate::Compare { field, op, value, kind: Some(kind) });
        }
        if self.tokens.get(self.at).is_some_and(|t| t.0 == 'w')
            && self.tokens.get(self.at + 1).is_some_and(|t| t.0 == '(') {
            let name = self.id()?;
            self.sym('(');
            let mut p = self.function_predicate(name, area)?;
            if let Predicate::UnknownFunction {fields, ..} = &mut p { fields.push(field); }
            return Ok(p);
        }
        let t = self.tokens.get(self.at).ok_or("SQL comparison literal missing")?;
        self.at += 1;
        Self::scalar_comparison(field, op, t)
    }
    fn scalar_comparison(field: String, op: Comparison, t: &Token) -> Result<Predicate, String> {
        if matches!(op, Comparison::Eq | Comparison::Ne) {
            let p = Self::literal_value(field, t)?;
            return Ok(if op == Comparison::Ne {
                Predicate::Not(Box::new(p))
            } else {
                p
            });
        }
        if !matches!(t.0, '\'' | 'n') {
            return Err("SQL comparison literal expected".into());
        }
        let value = t.1.clone();
        Ok(Predicate::Compare {
            field,
            op,
            value,
            kind: None,
        })
    }
}
pub(super) fn tokenize(sql: &str) -> Result<Vec<Token>, String> {
    if sql.len() > 16384 {
        return Err("SQL statement limit".into());
    }
    let mut chars = sql.chars().peekable();
    let mut tokens: Vec<Token> = Vec::new();
    let mut parentheses = 0usize;
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            // Multi-character comparison operators must be contiguous.
            // Keep this in the lexer so SELECT and WHERE agree about it.
            if tokens.last().is_some_and(|t| matches!(t.0, '<' | '>')) {
                while chars.peek().is_some_and(|next| next.is_whitespace()) {
                    chars.next();
                }
                if chars.peek().is_some_and(|next| matches!(next, '=' | '>')) {
                    return Err("SQL comparison expected".into());
                }
            }
            continue;
        }
        if c == '\'' || c == '"' {
            let mut s = String::new();
            loop {
                match chars.next() {
                    // An identifier at end of input consumes the rest of
                    // the token, including in FROM. Its validity is checked
                    // by the parser/binder. An unfinished string is error 609.
                    None if c == '"' => break,
                    None => return Err("unterminated SQL quote".into()),
                    Some(v) if v == c => {
                        if chars.peek() == Some(&c) {
                            chars.next();
                            s.push(c);
                        } else {
                            break;
                        }
                    }
                    Some(v) => s.push(v),
                }
            }
            tokens.push(Token(c, s));
        } else if c.is_alphabetic() || c == '_' {
            let mut s = c.to_string();
            while chars
                .peek()
                .is_some_and(|v| v.is_alphanumeric() || *v == '_')
            {
                s.push(chars.next().unwrap());
            }
            tokens.push(Token('w', s));
        } else if c.is_ascii_digit() || c == '-' && chars.peek().is_some_and(char::is_ascii_digit) {
            let mut s = c.to_string();
            while chars.peek().is_some_and(|v| v.is_ascii_digit()) {
                s.push(chars.next().unwrap());
            }
            tokens.push(Token('n', s));
        } else if "*.=;(),<>{}+-/?".contains(c) {
            // Alternative comparison spellings require adjacent characters.
            // Keep spaced '= >' invalid, as in the native lexer.
            if c == '=' && chars.peek().is_some_and(|c| matches!(c, '<' | '>')) {
                let direction = chars.next().unwrap();
                tokens.push(Token(direction, direction.to_string()));
                tokens.push(Token('=', "=".into()));
                if tokens.len() > 4096 { return Err("SQL token limit".into()); }
                continue;
            }
            if c == '(' {
                parentheses += 1;
            } else if c == ')' {
                // K5 stops at an unmatched closing parenthesis. Its suffix is
                // not another condition, including any trailing ORDER BY.
                // Both SELECT parsers still validate the complete prefix;
                // quoted text and balanced lists/subqueries are unaffected.
                if parentheses == 0 {
                    break;
                }
                parentheses -= 1;
            }
            tokens.push(Token(c, c.to_string()));
        } else {
            return Err(format!("unsupported SQL character {c:?}"));
        }
        if tokens.len() > 4096 {
            return Err("SQL token limit".into());
        }
    }
    Ok(tokens)
}
pub fn parse(sql: &str) -> Result<Select, String> {
    parse_tokens(tokenize(sql)?)
}

pub(super) fn parse_tokens(tokens: Vec<Token>) -> Result<Select, String> {
    let mut p = Parser {
        tokens,
        at: 0,
        depth: 0,
        table_alias: None,
    };
    let query = p.select()?;
    p.sym(';');
    if p.at != p.tokens.len() {
        return Err(format!(
            "unsupported SQL suffix at {:?}; nothing executed",
            p.tokens.get(p.at).map(|t| &t.1)
        ));
    }
    Ok(query)
}




impl Parser {
    fn select(&mut self) -> Result<Select, String> {
        let p = self;
        if !p.kw("SELECT") {
            if p.tokens.get(p.at).is_some_and(|t| t.0 == 'w' && t.1.eq_ignore_ascii_case("SELECT")) {
                return Err("SQL SELECT expected".into());
            }
            return Err("SQL supports SELECT only".into());
        }
        let distinct = !p.kw("ALL") && p.kw("DISTINCT");
        let mut projection = Projection::new(Vec::new());
        let mut qualifiers = Vec::new();
        if p.sym('*') {
            projection.0.push(Column::All);
        } else { loop {
            if projection.0.len() >= MAX_COLUMNS {
                return Err("SQL column limit".into());
            }
            projection.0.push(if p.is_expression() {
                Column::Expression(p.expression(&mut qualifiers)?)
            } else if p.kw("ANNOTATION") {
                if !p.sym('(') {
                    return Err("SQL ANNOTATION requires parentheses".into());
                }
                if !p.kw("OBJECT") {
                    let qualifier = p.id()?;
                    if !p.sym('.') || !p.kw("OBJECT") {
                        return Err("SQL ANNOTATION requires OBJECT".into());
                    }
                    qualifiers.push(qualifier);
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
                    qualifiers.push(name);
                    if p.kw("OID") {
                        Column::Oid
                    } else if p.kw("OBJECT") {
                        Column::Object
                    } else {
                        Column::Field(p.id()?)
                    }
                } else {
                    Column::Field(name)
                }
            });
            if let Some(label) = p.alias()? {
                projection.set_label(projection.0.len() - 1, label);
            }
            if !p.sym(',') {
                break;
            }
        } }
        if !p.kw("FROM") {
            return Err("SQL FROM missing".into());
        }
        let area = p.id()?;
        // A table alias supplements the actual name. A nested SELECT gets
        // its own qualifier and restores the outer scope when it finishes.
        let table_alias = p.alias()?;
        let outer_alias = std::mem::replace(&mut p.table_alias, table_alias);
        if qualifiers.iter().any(|q| !p.matches_area(q, &area)) {
            return Err("SQL qualifier does not match FROM".into());
        }
        let predicate = if p.kw("WHERE") {
            p.predicate(&area)?
        } else {
            Predicate::All
        };
        let mut order = Vec::new();
        let mut order_kinds = Vec::new();
        if p.kw("ORDER") {
            if !p.kw("BY") {
                return Err("SQL ORDER requires BY".into());
            }
            loop {
                if order.len() >= 16 {
                    return Err("SQL ordering limit".into());
                }
                let token = p.tokens.get(p.at).ok_or("SQL identifier missing")?;
                let numeric = token.0 == 'n';
                let mut kind = if numeric { OrderKind::Number }
                    else if token.0 == 'w' && token.1 == "KODEKS_NAME" { OrderKind::Name }
                    else if token.0 == 'w' && token.1 == "FREETEXT_RANK" { OrderKind::Rank }
                    else { OrderKind::Field };
                let mut field = if numeric { let name = token.1.clone(); p.at += 1; name } else { p.id()? };
                if p.sym('.') {
                    if !p.matches_area(&field, &area) {
                        return Err("SQL qualifier does not match FROM".into());
                    }
                    field = p.id()?;
                    kind = OrderKind::Field;
                }
                // K-SQL orders relevance by best match first. An explicit
                // ASC preserves that order. DESC reverses it.
                let reverse = p.kw("DESC");
                if !reverse {
                    p.kw("ASC");
                }
                let descending = if kind == OrderKind::Rank { !reverse } else { reverse };
                order.push((field, descending));
                order_kinds.push(kind);
                if !p.sym(',') {
                    break;
                }
            }
        }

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
