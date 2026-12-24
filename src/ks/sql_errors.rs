//! Catchable SQL diagnostics at the KS API boundary. Engine failures, limits,
//! cancellation and unimplemented query plans must remain host errors.
use super::{host::api_error, sql::{Comparison, Literal, LiteralType, Predicate, Select}};
use crate::db::schema::{Area, Schema};

fn diagnostic(state: &str, message: &str, sql: &str) -> String {
    api_error(668, &format!("Ошибка выполнения SQL {state} \n{message}\n{sql}"))
}

/// Native message identifiers also determine the last character of a full
/// statement buffer. Keep this property with the diagnostic, not the parser.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(super) enum Issue {
    MissingOperator = 7,
    MissingField = 8,
    InvalidDigit = 11,
    MissingAlias = 13,
    InvalidList = 14,
    MissingTable = 15,
    OpenParen = 17,
    CloseParen = 18,
    MissingFrom = 22,
    MissingBy = 23,
    OrderKeys = 25,
    ExtraComma = 26,
    MissingJoin = 27,
    Statement = 28,
    Argument = 29,
    EmptyName = 40,
    Pseudo = 51,
    Table = 52,
    Field = 53,
    Type = 59,
    Function = 60,
    General = 61,
    Join = 62,
}

impl Issue {
    fn text(self) -> &'static str {
        match self {
            Self::MissingOperator => "Пропущен оператор",
            Self::MissingField => "Пропущено имя поля",
            Self::InvalidDigit => "Ошибочный символ в числе",
            Self::MissingAlias => "Отсутствует имя после AS",
            Self::InvalidList => "Недопустимые символы в списке полей",
            Self::MissingTable => "Отсутствует имя таблицы",
            Self::OpenParen => "Нет открывающей скобки",
            Self::CloseParen => "Нет закрывающей скобки",
            Self::MissingFrom => "В SELECT отсутствует FROM",
            Self::MissingBy => "После ORDER отсутствует BY",
            Self::OrderKeys => "Нет аргументов в ORDER BY",
            Self::ExtraComma => "Лишняя запятая",
            Self::MissingJoin => "Нет JOIN после CROSS, INNER, OUTER или UNION",
            Self::Statement => "SQL-оператор не найден",
            Self::Argument => "Аргумент функции отсутствует либо его тип недопустим",
            Self::EmptyName => "",
            Self::Pseudo => "Не указана или не существует таблица псевдополя",
            Self::Table => "Несуществующая таблица",
            Self::Field => "Несуществующее поле",
            Self::Type => "Ошибочный тип операндов",
            Self::Function => "Неизвестная функция",
            Self::General => "Общая ошибка",
            Self::Join => "Недопустимое условие соединения",
        }
    }

    fn render(self, state: Option<&str>, detail: Option<&str>, sql: &str, mark: Mark) -> String {
        let mut message = match state {
            Some(state) => format!("Ошибка выполнения SQL {state} \n{}", self.text()),
            None => format!("Ошибка SQL 42000 \n{}", self.text()),
        };
        if let Some(detail) = detail.filter(|s| !s.is_empty()) {
            message.push_str(": ");
            message.push_str(detail);
        }
        if !sql.is_empty() {
            message.push('\n');
            if mark.append(&mut message, sql, self as u8).is_err() {
                return api_error(609, "Insert out of range");
            }
        }
        api_error(668, &message)
    }

    pub(super) fn arithmetic_type_error(op: char) -> String {
        Self::Type.render(Some("HY004"), Some(&op.to_string()), "", Mark::default())
    }

    fn execute(self, state: &str, detail: &str, sql: &str, span: std::ops::Range<usize>) -> String {
        self.render(Some(state), Some(detail), sql, Mark::token(sql, span))
    }
}

/// KS offsets count single-byte characters. Rust token spans count UTF-8 bytes.
/// The stored width excludes delimiters. They are added *after* checking that
/// the mark fits the displayed text, based on the character at its final offset.
#[derive(Default)]
struct Mark {
    start: usize,
    width: usize,
}

impl Mark {
    fn token(sql: &str, span: std::ops::Range<usize>) -> Self {
        let Some(raw) = sql.get(span.clone()) else { return Self::default(); };
        let quoted = raw.starts_with(['"', '\'']);
        Self {
            start: sql[..span.start].chars().count(),
            width: raw.chars().count().saturating_sub(2 * usize::from(quoted)),
        }
    }

    fn literal(sql: &str, literal: Literal) -> Self {
        let span = literal.span();
        if literal.kind != LiteralType::String || span.start == 0 {
            return Self::token(sql, span);
        }
        let Some(raw) = sql.get(span.clone()) else { return Self::default(); };
        Self {
            start: sql[..span.start].chars().count(),
            width: raw.chars().count() - raw.matches("''").count(),
        }
    }

    fn append(self, out: &mut String, sql: &str, id: u8) -> Result<(), ()> {
        const CAPACITY: usize = 256;
        let mut text: Vec<char> = sql.chars().take(CAPACITY).collect();
        if text.len() == CAPACITY {
            // In this layout the low byte of the message id follows a full
            // buffer. Synthesize it explicitly, never read beyond the source.
            text.push(char::from(id));
        }
        let width = if self.width > text.len() { 0 } else { self.width };
        let start = if self.start > text.len() - width { 0 } else { self.start };
        let quotes = matches!(text.get(start), Some('"' | '\''));
        let end = start + width + 2 * usize::from(quotes);
        if end > text.len() + 1 {
            return Err(());
        }
        out.extend(&text[..start]);
        out.push_str("<< ");
        out.extend(&text[start..end.min(text.len())]);
        // A closing mark past the string terminator is not visible to KS.
        if end <= text.len() {
            out.push_str(" >>");
            out.extend(&text[end..]);
        }
        Ok(())
    }
}

pub(super) fn syntax(sql: &str, span: std::ops::Range<usize>, issue: Issue) -> String {
    issue.render(None, None, sql, Mark::token(sql, span))
}

pub(super) fn missing_area(sql: &str, span: std::ops::Range<usize>) -> String {
    // The FREETEXT table diagnostic uses the token kind (identifier 0x13,
    // number 0x26) as its character offset and the decoded token length.
    let Some(token) = sql.get(span) else {
        return diagnostic("42S01", "Несуществующая таблица", sql);
    };
    let offset = if token.starts_with(|c: char| c.is_ascii_digit() || c == '-') { 0x26 } else { 0x13 };
    let width = token.trim_matches('"').chars().count();
    Issue::Table.render(Some("42S01"), None, sql, Mark { start: offset, width })
}

fn unknown_field(sql: &str, name: &str) -> String {
    unknown_column(sql, name, false)
}

// The marker for a qualified sort key starts on the alias and has the
// character width of the field, plus any quotes around the alias itself.
pub(super) fn order_span(sql: &str, first: &super::sql::Token, field: &str, qualified: bool) -> std::ops::Range<usize> {
    if !qualified {
        return first.span();
    }
    let start = first.span().start;
    let width = field.chars().count() + 2 * usize::from(first.0 == '"');
    let end = sql[start..].char_indices().nth(width).map_or(sql.len(), |(at, _)| start + at);
    start..end
}

fn unknown_column(sql: &str, name: &str, order: bool) -> String {
    let mut span=0..0;
    if let Ok(tokens) = super::sql::tokenize(sql) {
        let mut candidates = tokens.iter().enumerate()
            .filter(|(_, t)| matches!(t.0, 'w' | '"') && t.1 == name);
        if let Some((i, t)) = if order { candidates.next_back() } else { candidates.next() } {
            span = if order && i >= 2 && tokens[i - 1].0 == '.' {
                order_span(sql, &tokens[i - 2], name, true)
            } else {
                t.span()
            };
        }
    }
    unknown_at(sql, name, span)
}

pub(super) fn unknown_at(sql: &str, name: &str, span: std::ops::Range<usize>) -> String {
    Issue::Field.execute("42S22", name, sql, span)
}

pub(super) fn unknown_table(sql: &str, name: &str, span: std::ops::Range<usize>) -> String {
    Issue::Table.execute("42S02", name, sql, span)
}

pub(super) fn unbound_pseudo(sql: &str, name: &str) -> String {
    Issue::Pseudo.execute("42S02", name, sql, 0..0)
}

pub(super) fn unknown_qualifier(sql: &str, name: &str, field: Option<&str>) -> String {
    // When a qualifier has no table, the legacy diagnostic starts at
    // offset zero. Named fields are highlighted in blocks of ten bytes.
    let width=field.map_or(0, |f| 10 * (1+f.chars().count()/10));
    Issue::Table.render(Some("42S02"), Some(name), sql, Mark { start: 0, width })
}

pub(super) fn parse_error(error: String, sql: &str) -> String {
    // Verified native lexer error; the numeric code is not the SQL code 668.
    if error == "unterminated SQL quote" { return api_error(609, "Index out of range"); }
    if error == "CONTAINS area mismatch" { return api_error(102, ""); }
    if matches!(error.as_str(), "invalid SQL calendar date" | "invalid SQL time") {
        return api_error(786, "Неверное значение даты или времени");
    }
    // Only malformed constructs of the implemented grammar. Do not turn
    // unsupported features (joins, aggregates, limits) into recoverable errors.
    let syntax = matches!(error.as_str(),
        "SQL identifier missing" | "SQL identifier expected" |
        "SQL FROM missing" |
        "SQL literal missing" | "SQL expression expected" | "SQL numeric literal invalid" |
        "SQL comparison literal missing" | "SQL comparison literal expected" |
        "SQL IS requires NULL or NOT NULL" | "SQL ORDER requires BY" |
        "SQL BETWEEN requires AND" |
        "SQL date escape closing brace missing" | "SQL date must be quoted" |
        "SQL date literal missing" | "SQL qualifier does not match FROM" |
        "SQL date syntax" | "SQL date parts" | "SQL predicate requires a string literal or link OID" |
        "SQL comparison expected");
    if syntax { diagnostic("42000", &error, sql) } else { error }
}

/// Prepare a local SELECT without executing it. A question mark inside a
/// quoted value stays literal. A parameter without a native binding slot
/// fails only at execute time, after checking the statement and field names.
pub(super) fn prepare(
    sql: &str, host: Option<&dyn super::database::DatabaseHost>, scope: u32,
    list_area: Option<u16>,
) -> Result<Option<String>, String> {
    use super::sql::{parse_tokens, tokenize};
    if sql.trim().is_empty() { return Ok(Some(api_error(604, ""))); }
    let mut tokens = tokenize(sql).map_err(|e| parse_error(e, sql))?;
    let mut missing = false;
    if tokens.iter().any(|t| t.0 == '?') {
        // Parentheses in WHERE inherit their enclosing clause. A subquery
        // starts a new SELECT; its ORDER BY ends at its own closing ')'.
        #[derive(Clone, Copy)]
        enum Clause { Projection, Source, Order }
        let mut clause = Clause::Projection;
        let mut stack = Vec::new();
        for token in &mut tokens {
            match token.0 {
                '(' => stack.push(clause),
                ')' => if let Some(outer) = stack.pop() { clause = outer; },
                'w' if token.1 == "SELECT" => clause = Clause::Projection,
                'w' if token.1 == "FROM" => clause = Clause::Source,
                'w' if token.1 == "ORDER" => clause = Clause::Order,
                '?' if matches!(clause, Clause::Source) => {
                    // Validate the grammar only. Never execute this placeholder.
                    token.0 = 'n';
                    token.1 = "1".into();
                    missing = true;
                }
                _ => {}
            }
        }
    }
    if list_area.is_some() {
        let Some(table) = tokens.windows(2).find(|w|
            w[0].0 == 'w' && w[0].1.eq_ignore_ascii_case("FROM")).map(|w| &w[1]) else {
                return Err(diagnostic("42000", "SQL FROM missing", sql));
            };
        if table.0 != 'w' || !table.1.eq_ignore_ascii_case("KODEKS_DOCLIST") {
            if table.1.eq_ignore_ascii_case("KODEKS_DOCLIST") {
                return Err(diagnostic("42S02", "Несуществующая таблица: KODEKS_DOCLIST", sql));
            }
            return Err(api_error(102, ""));
        }
    }
    let schema = host.map(|h| h.shared_schema(scope)).transpose()?;
    // Use the same placeholder substitutions for both grammars. Keep the
    // original spans in the request so a '?' in quotes is always literal.
    if let Some(join) = super::sql_join::parse_tokens(sql, &tokens, schema.as_deref())
        .map_err(|e| parse_error(e, sql))? {
        let deferred = match schema.as_deref() {
            Some(schema) => join.validate(schema, sql)?,
            None => None,
        };
        if missing { return Ok(Some(api_error(609, "Index out of range"))); }
        return Ok(deferred);
    }
    match parse_tokens(tokens, sql, schema.as_deref()) {
        Ok(mut query) => {
            let mismatch = if let Some(schema) = schema.as_deref() {
                match list_area {
                    Some(u16::MAX) => {
                        // Only identity columns are shared by a mixed list.
                        validate_in(&query, &super::host::BoundList::mixed_area(), schema, sql)?
                    }
                    Some(id) => {
                        let area = schema.areas.get(&id).ok_or_else(|| api_error(102, ""))?;
                        query.area = area.name.clone();
                        validate_in(&query, area, schema, sql)?
                    }
                    None => validate_select(&query, schema, sql)?,
                }
            } else {
                None
            };
            if missing { return Ok(Some(api_error(609, "Index out of range"))); }
            if let Some(error) = mismatch {
                return Ok(Some(error.message(sql)));
            }
            if let Some(schema) = schema.as_deref() {
                if let Some(error) = subquery_error(&query, schema, sql) { return Ok(Some(error)); }
            }
            Ok(deferred_error(&query, sql))
        }
        Err(error) => Err(parse_error(error, sql)),
    }
}

pub(super) fn disjoint_or(sql: &str) -> String {
    Issue::General.execute("HY000", "OR", sql, 0..0)
}

pub(super) fn join_type_error(sql: &str) -> String {
    Mismatch::operator("=").message(sql)
}

pub(super) fn execution_error(error: String, sql: &str) -> String {
    if error == super::sql::CURSOR_NOT_TYPE {
        return Mismatch::operator("NOT").message(sql);
    }
    if matches!(error.as_str(), "SQL OID literal invalid" | "SQL OID comparison requires an integer")
        || error.starts_with("SQL comparison type mismatch for ") {
        diagnostic("HY004", &error, sql)
    } else { error }
}

fn has_freetext(p: &Predicate) -> bool {
    match p {
        Predicate::FreeText(..) => true,
        Predicate::And(a,b) | Predicate::Or(a,b) | Predicate::Between(a,b,_) => has_freetext(a) || has_freetext(b),
        Predicate::Not(p) => has_freetext(p),
        _ => false,
    }
}
pub(super) fn not_a_search() -> String {
    api_error(600, "Попытка выполнить select не для результата поиска")
}

// A scalar IN opens a pair of cursors. A link or OID IN uses an identity
// set. K5 rejects invalid combinations at execute time, after both scopes
// have been resolved. Source offsets here count characters, not UTF-8 bytes.
fn subquery_error(query: &Select, schema: &Schema, sql: &str) -> Option<String> {
    if !query.predicate.has_subquery() { return None; }
    let area = schema.area(&query.area)?;
    let mut fields = std::collections::BTreeMap::new();
    let mut scalar = false;
    let mut identity = false;
    let mut union = false;
    let mut todo = vec![(&query.predicate, false)];
    let incompatible = |kind, with_identity, slot| {
        if kind == 13 {
            Mismatch::operator("DOUBLE").message(sql)
        } else {
            // The native diagnostic uses a pair of operand descriptors
            // for a link target, a field slot for a scalar target.
            let mark = if with_identity {
                Mark { start: 0, width: 24 }
            } else {
                Mark { start: 7, width: slot }
            };
            Issue::Type.render(Some("HY004"), Some("VARCHAR"), sql, mark)
        }
    };
    while let Some((p, negated)) = todo.pop() {
        match p {
            Predicate::Not(v) => todo.push((v, !negated)),
            Predicate::And(l, r) | Predicate::Or(l, r) | Predicate::Between(l, r, _) => {
                if matches!(p, Predicate::Or(..)) && (l.has_subquery() || r.has_subquery()) {
                    union = true;
                }
                todo.push((r, negated));
                todo.push((l, negated));
            }
            // IN over literals retains a wrapper until type checking.
            // Walk its comparisons in the same order as an explicit OR:
            // earlier fields determine the slot of a later subquery.
            Predicate::InList { arms, .. } => todo.push((arms, negated)),
            Predicate::InQuery(field, inner, not_in) => {
                let outer_kind = if field == "OID" { 0 } else {
                    area.fields.values().find(|f| f.name == *field)?.kind
                };
                let inner_area = schema.area(&inner.area)?;
                let inner_kind = match inner.projection.0.first()? {
                    super::host::Column::Oid => 0,
                    col => col.definition(inner_area)?.kind,
                };
                // A sorted scalar subquery follows the materialized result
                // path, just as a negative membership test does.
                let materialized = *not_in || !inner.order.is_empty();
                if matches!(outer_kind, 0 | 5) {
                    if !matches!(inner_kind, 0 | 5) {
                        return Some(if materialized {
                            api_error(668, "Ошибка выполнения SQL FillResultsDocArray2 \nОбщая ошибка")
                        } else { join_type_error(sql) });
                    }
                    identity = true;
                    if let Some(e) = subquery_error(inner, schema, sql) { return Some(e); }
                    continue;
                }
                let slot = fields.get(field).copied().unwrap_or(fields.len());
                if matches!(inner_kind, 0 | 5) || materialized || scalar {
                    return Some(incompatible(outer_kind, matches!(inner_kind, 0 | 5), slot));
                }
                if inner_kind != outer_kind || !matches!(outer_kind, 1 | 2 | 3 | 12 | 13) {
                    return Some(join_type_error(sql));
                }
                if negated {
                    return Some(Issue::Join.execute("HY000", "!=", sql, 0..1));
                }
                if inner.distinct { return Some(not_a_search()); }
                if inner.predicate.has_subquery() {
                    return Some(incompatible(outer_kind, false, slot + 1));
                }
                if identity {
                    return Some(if fields.is_empty() {
                        Mismatch::operator("Two fields condition").message(sql)
                    } else {
                        Issue::General.execute("HY000", "AND", sql, 0..0)
                    });
                }
                scalar = true;
            }
            Predicate::Link { field, .. } | Predicate::Set { field, .. } |
            Predicate::Compare { field, .. } | Predicate::Text { field, .. } |
            Predicate::IsNull { field, .. } | Predicate::FieldContains { field, .. } => {
                let next = fields.len();
                fields.entry(field).or_insert(next);
            }
            _ => {}
        }
    }
    (union && scalar).then(|| api_error(604, ""))
}

fn deferred_error(query: &Select, sql: &str) -> Option<String> {
    use super::sql::OrderKind;
    if query.order_kinds.contains(&OrderKind::Number) {
        let span=super::sql::tokenize(sql).ok().and_then(|tokens|tokens.iter().rev()
            .find(|t|t.0=='n').map(|t|t.span())).unwrap_or(0..0);
        Some(Issue::Type.execute("HY004", "ORDER BY", sql, span))
    } else if query.order_kinds.contains(&OrderKind::Rank) && !has_freetext(&query.predicate) {
        Some(Issue::General.execute("HY000", "FREETEXT", sql, 0..0))
    } else {
        // Validate expression structure here. Empty CONTAINS can be a
        // residual filter or an index operation. Only the open cursor knows
        // how many candidates the previous conditions have left.
        fn check(p: &Predicate, sql: &str) -> Result<bool, String> {
            Ok(match p {
                Predicate::Bare { .. } => return Err(not_a_search()),
                Predicate::UnknownFunction {..} => {
                    return Err(Issue::Function.execute("HY000", "", sql, 0..0));
                }
                Predicate::Hyperlinked(..) => true,
                Predicate::InQuery(_, query, _) => {
                    if let Some(error) = deferred_error(query, sql) { return Err(error); }
                    false
                }
                Predicate::And(a,b) => check(a, sql)? | check(b, sql)?,
                // Each name mask is valid in isolation. The two context
                // searches cannot form a range when opening the cursor.
                Predicate::Between(a,b,_)
                    if matches!(a.as_ref(), Predicate::FieldContains { name_alias: true, .. })
                    && matches!(b.as_ref(), Predicate::FieldContains { name_alias: true, .. }) =>
                {
                    return Err(Issue::General.execute("HY000", "AND", sql, 0..0));
                }
                Predicate::Or(a,b) | Predicate::Between(a,b,_) => {
                    if check(a, sql)? | check(b, sql)? { return Err(api_error(604, "")); }
                    false
                }
                Predicate::Not(inner) => { check(inner, sql)?; false }
                _ => false,
            })
        }
        check(&query.predicate, sql).err()
    }
}

pub(super) fn field(area: &Area, name: &str, sql: &str) -> Result<(), String> {
    if name == "OID" || area.fields.values().any(|f| f.name == name) {
        Ok(())
    } else { Err(unknown_field(sql, name)) }
}

/// Name resolution fails immediately. A type mismatch is only reported
/// when the caller executes the statement. Keep the location until then,
/// building the marked SQL text just once, even for a large IN list.
#[derive(Clone, Copy)]
struct Mismatch {
    label: &'static str,
    literal: Option<Literal>,
}

impl Mismatch {
    fn message(self, sql: &str) -> String {
        let mark = self.literal.map_or_else(Mark::default, |l| Mark::literal(sql, l));
        if matches!(self.label, "ISNULL" | "ISNOTNULL") {
            Issue::Join.render(Some("HY000"), Some(self.label), sql, mark)
        } else {
            Issue::Type.render(Some("HY004"), Some(self.label), sql, mark)
        }
    }

    fn operator(label: &'static str) -> Self {
        Self { label, literal: None }
    }

    fn operand(label: &'static str, literal: Literal) -> Self {
        Self { label, literal: Some(literal) }
    }
}

fn operand(
    area: &Area, name: &str, literal: Literal, op: Option<Comparison>, sql: &str,
) -> Result<Option<Mismatch>, String> {
    let like = op.is_none();
    if name == "OID" {
        return Ok((like || literal.kind != LiteralType::Number)
            .then_some(Mismatch::operand("OID", literal)));
    }
    if literal.name_alias {
        if !area.fields.contains_key(&1) {
            return Err(unknown_field(sql, name));
        }
        return Ok(Some(Mismatch::operand("NAME", literal)));
    }
    let kind = area.fields.values().find(|f| f.name == name)
        .ok_or_else(|| unknown_field(sql, name))?.kind;
    if literal.accepts(kind) && (!like || matches!(kind, 2 | 3)) {
        return Ok(None);
    }
    let label = match kind {
        1 => "DATE",
        2 | 3 => "VARCHAR",
        5 if op != Some(Comparison::Eq) => return Ok(Some(Mismatch::operator("LINK"))),
        5 if literal.kind == LiteralType::Number => return Ok(None),
        5 | 13 => "DOUBLE",
        12 => "TIMESTAMP",
        _ => return Ok(Some(Mismatch::operator("condition"))),
    };
    Ok(Some(Mismatch::operand(label, literal)))
}

fn predicate(
    p: &Predicate, area: &Area, schema: &Schema, sql: &str, negated: bool,
) -> Result<Option<Mismatch>, String> {
    // NOT is pushed down through AND and OR before the operator types
    // are checked. A keyword inside the relation (NOT IN, NOT BETWEEN,
    // IS NOT NULL, ...) is part of that relation and has no such effect.
    if negated && p.post_cursor_not() {
        let error = predicate(p, area, schema, sql, false)?;
        return Ok(error.or_else(|| Some(Mismatch::operator("NOT"))));
    }
    match p {
        Predicate::Bare { field: name, literal } => {
            if let Some(name) = name { field(area, name, sql)?; }
            if negated { return Ok(Some(Mismatch {label: "NOT", literal: *literal})); }
        }
        Predicate::UnknownFunction { fields } | Predicate::InvalidOperand { fields, .. } => {
            for name in fields { field(area, name, sql)?; }
            if let Predicate::InvalidOperand { operator, literal, .. } = p {
                return Ok(Some(Mismatch {label: operator, literal: *literal}));
            }
        }
        Predicate::And(a, b) | Predicate::Or(a, b) | Predicate::Between(a, b, _) => {
            let left = predicate(a, area, schema, sql, negated)?;
            let right = predicate(b, area, schema, sql, negated)?;
            if matches!(p, Predicate::Or(..)) &&
                (matches!(a.as_ref(), Predicate::Bare { .. }) || matches!(b.as_ref(), Predicate::Bare { .. }))
            {
                return Ok(Some(Mismatch::operator("OR")));
            }
            // Conditions are combined from the back of the expression stack.
            // For a range, the upper bound is checked before the lower one.
            if let Predicate::Between(_, upper, _) = p {
                // LongDouble accepts the six scalar comparisons but the
                // range operator fails when opening the cursor. The upper
                // bound is the top argument, including on an empty input.
                if let Predicate::Compare { field, literal, .. } = upper.as_ref() {
                    if !literal.name_alias && area.fields.values().any(|f| f.name == *field && f.kind == 13) {
                        return Ok(Some(Mismatch::operand("DOUBLE", *literal)));
                    }
                }
                if let (Some(lower), None, Predicate::Compare { literal, .. }) =
                    (left, right, upper.as_ref())
                {
                    return Ok(Some(match lower.label {
                        "VARCHAR" => Mismatch { label: "STRING", ..lower },
                        "OID" => Mismatch::operand("OID", *literal),
                        _ => lower,
                    }));
                }
            }
            return Ok(right.or(left));
        }
        Predicate::Not(inner) => return predicate(inner, area, schema, sql, !negated),
        Predicate::InList { field, arms, .. } => {
            // A DOUBLE column only accepts scalar comparisons. Resolve all
            // names first, but diagnose IN as a single operator.
            let mismatch = predicate(arms, area, schema, sql, false)?;
            if field.as_ref().is_some_and(|name| {
                name != "OID" && area.fields.values().any(|f| f.name == *name && f.kind == 13)
            }) {
                return Ok(Some(Mismatch::operator("DOUBLE")));
            }
            return Ok(mismatch);
        }
        Predicate::FreeText(_, Some(links)) => {
            links.resolve(schema, sql)?;
        }
        Predicate::FieldContains { field: name, name_alias: false, literal, .. } => {
            let kind = area.fields.values().find(|f| f.name == *name)
                .ok_or_else(|| unknown_field(sql, name))?.kind;
            return Ok(match kind {
                2 | 3 => None,
                5 => Some(Mismatch::operator("LINK")),
                1 => Some(Mismatch::operand("DATE", *literal)),
                12 => Some(Mismatch::operand("TIMESTAMP", *literal)),
                13 => Some(Mismatch::operand("DOUBLE", *literal)),
                _ => Some(Mismatch::operator("condition")),
            });
        }
        Predicate::ConstantCondition { comparison, operator } => {
            // The optimizer pushes NOT through AND/OR. Only a resulting
            // inequality can reach execute() with no field on either side.
            if let Some(op) = comparison {
                if !matches!((*op, negated), (Comparison::Ne, false) | (Comparison::Eq, true)) {
                    return Err(Issue::General.execute("HY000", "Optimize", sql, 0..0));
                }
            }
            return Ok(Some(Mismatch::operator(operator)));
        }
        Predicate::InQuery(name, query, _) => {
            field(area, name, sql)?;
            return validate_select(query, schema, sql);
        }
        Predicate::FieldContains { field: name, name_alias: true, .. } |
        Predicate::IsNull { field: name, name_alias: true, .. } => {
            if !area.fields.contains_key(&1) { return Err(unknown_field(sql, name)); }
        }
        Predicate::Compare { field, op, literal, .. } => {
            return operand(area, field, *literal, Some(*op), sql);
        }
        Predicate::Text { field, like, literal, .. } => {
            return operand(area, field, *literal, (!like).then_some(Comparison::Eq), sql);
        }
        Predicate::IsNull { field: name, .. } | Predicate::Link { field: name, .. } |
        Predicate::Set { field: name, .. } => {
            field(area, name, sql)?;
        }
        _ => {}
    }
    Ok(None)
}

/// Native binds names at prepare time, including empty-result queries. This
/// examines only the shared schema; it does not execute a query or open records.
pub(super) fn validate(query: &Select, schema: &Schema, sql: &str) -> Result<Option<String>, String> {
    if let Some(error) = validate_select(query, schema, sql)? {
        return Ok(Some(error.message(sql)));
    }
    Ok(subquery_error(query, schema, sql).or_else(|| deferred_error(query, sql)))
}

fn validate_select(query: &Select, schema: &Schema, sql: &str) -> Result<Option<Mismatch>, String> {
    let area = schema.area(&query.area).ok_or_else(|| {
        let span=super::sql::tokenize(sql).ok().and_then(|tokens|tokens.windows(2)
            .find(|p| p[0].0=='w' && p[0].1=="FROM" && p[1].1==query.area)
            .map(|p|p[1].span())).unwrap_or(0..0);
        unknown_table(sql, &query.area, span)
    })?;
    validate_in(query, area, schema, sql)
}

fn validate_in(
    query: &Select, area: &Area, schema: &Schema, sql: &str,
) -> Result<Option<Mismatch>, String> {
    for column in &query.projection.0 {
        if let super::host::Column::Expression(expression) = column {
            for name in expression.fields() { field(area, name, sql)?; }
        }
        if column.is_field() && column.definition(area).is_none() {
            return Err(unknown_field(sql, column.name()));
        }
    }
    let deferred = predicate(&query.predicate, area, schema, sql, false)?;
    for (i, (name, _)) in query.order.iter().enumerate() {
        use super::sql::OrderKind;
        let valid = match query.order_kinds.get(i).unwrap_or(&OrderKind::Field) {
            OrderKind::Name => area.fields.contains_key(&1),
            OrderKind::Field => !name.eq_ignore_ascii_case("OID")
                && area.fields.values().any(|f| f.name == *name),
            _ => true,
        };
        if !valid { return Err(unknown_column(sql, name, true)); }
    }
    // Opening an empty context index can fail before the stack machine
    // reaches a prefix NOT. Only the executor knows its candidate count.
    if matches!(deferred, Some(Mismatch { label: "NOT", literal: None }))
        && query.predicate.has_empty_context()
    {
        return Ok(None);
    }
    Ok(deferred)
}
