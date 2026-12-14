//! Catchable SQL diagnostics at the KS API boundary. Engine failures, limits,
//! cancellation and unimplemented query plans must remain host errors.
use super::{host::api_error, sql::{Predicate, Select}};
use crate::db::schema::{Area, Schema};

fn diagnostic(state: &str, message: &str, sql: &str) -> String {
    api_error(668, &format!("Ошибка выполнения SQL {state} \n{message}\n{sql}"))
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
        "SQL SELECT expected" | "SQL FROM missing" | "SQL closing parenthesis missing" |
        "SQL literal missing" |
        "CONTAINS requires parentheses" | "CONTAINS query missing" |
        "CONTAINS text missing" | "CONTAINS expects a string" |
        "CONTAINS closing parenthesis missing" |
        "FREETEXT requires parentheses" | "FREETEXT text missing" |
        "FREETEXT expects a string" | "FREETEXT closing parenthesis missing" |
        "SQL comparison literal missing" | "SQL comparison literal expected" |
        "SQL IS requires NULL or NOT NULL" | "SQL ORDER requires BY" |
        "SQL IN closing parenthesis missing" | "SQL BETWEEN requires AND" |
        "SQL date escape closing brace missing" | "SQL date must be quoted" |
        "SQL date literal missing" | "SQL qualifier does not match FROM" |
        "SQL date syntax" | "SQL date parts" | "SQL predicate requires a string literal or link OID" |
        "SQL comparison expected" | "unsupported SQL character '!'");
    let suffix = error.strip_prefix("unsupported SQL suffix at Some(\"")
        .and_then(|s| s.split_once("\")")).map(|(token, _)| token);
    let unknown_suffix = suffix.is_some_and(|token| !matches!(token.to_ascii_uppercase().as_str(),
        "GROUP" | "HAVING" | "LIMIT" | "OFFSET" | "UNION" | "INTERSECT" |
        "EXCEPT" | "JOIN" | "INNER" | "LEFT" | "RIGHT" | "FULL" | "FETCH" |
        "FOR" | "WINDOW" | "AS"));
    if syntax || unknown_suffix { diagnostic("42000", &error, sql) } else { error }
}

pub(super) fn prepare(sql: &str, host: Option<&dyn super::database::DatabaseHost>, scope: u32) -> Result<Option<String>, String> {
    match super::sql::parse(sql) {
        Ok(query) => {
            if let Some(host) = host { validate(&query, host.shared_schema(scope)?.as_ref(), sql)?; }
            Ok(deferred_error(&query, sql))
        }
        Err(error) => {
            match super::sql_join::parse(sql).map_err(|e| parse_error(e, sql))? {
                Some(join) => {
                    if let Some(host) = host { join.validate(host.shared_schema(scope)?.as_ref(), sql)?; }
                    Ok(None)
                }
                None => Err(parse_error(error, sql)),
            }
        }
    }
}

pub(super) fn execution_error(error: String, sql: &str) -> String {
    if matches!(error.as_str(), "SQL OID literal invalid" | "SQL OID comparison requires an integer")
        || error.starts_with("SQL comparison type mismatch for ") {
        diagnostic("HY004", &error, sql)
    } else { error }
}

fn has_freetext(p: &Predicate) -> bool {
    match p {
        Predicate::FreeText(_) => true,
        Predicate::And(a,b) | Predicate::Or(a,b) | Predicate::Between(a,b,_) => has_freetext(a) || has_freetext(b),
        Predicate::Not(p) => has_freetext(p),
        _ => false,
    }
}
fn deferred_error(query: &Select, sql: &str) -> Option<String> {
    use super::sql::OrderKind;
    if query.order_kinds.contains(&OrderKind::Number) {
        Some(diagnostic("HY004", "Ошибочный тип операндов: ORDER BY", sql))
    } else if query.order_kinds.contains(&OrderKind::Rank) && !has_freetext(&query.predicate) {
        Some(diagnostic("HY000", "Общая ошибка: FREETEXT", sql))
    } else {
        // K5 can evaluate an empty context against a point lookup as a
        // residual condition (no matches). A standalone context search
        // needs a term and instead raises 604 when execute() is called.
        // Classify each subtree once. An IN subquery has its own search plan.
        enum Search { Point, Scan, EmptyContext }
        fn search(p: &Predicate, sql: &str) -> Result<Search, String> {
            use Search::*;
            Ok(match p {
                Predicate::Link { field, .. } if field == "OID" => Point,
                Predicate::Text { like: false, .. } => Point,
                Predicate::Contains(text) | Predicate::FieldContains {text, ..}
                    if text.is_empty() => EmptyContext,
                Predicate::InQuery(_, query) => {
                    if let Some(error) = deferred_error(query, sql) { return Err(error); }
                    Scan
                }
                Predicate::And(a,b) => match (search(a, sql)?, search(b, sql)?) {
                    (Point, _) | (_, Point) => Point,
                    (EmptyContext, _) | (_, EmptyContext) => EmptyContext,
                    _ => Scan,
                },
                Predicate::Or(a,b) | Predicate::Between(a,b,_) => match (search(a, sql)?, search(b, sql)?) {
                    (Point, Point) if matches!(p, Predicate::Or(..)) => Point,
                    (EmptyContext, _) | (_, EmptyContext) => EmptyContext,
                    _ => Scan,
                },
                Predicate::Not(p) if matches!(search(p, sql)?, EmptyContext) => EmptyContext,
                _ => Scan,
            })
        }
        match search(&query.predicate, sql) {
            Ok(Search::EmptyContext) => Some(api_error(604, "")),
            Err(error) => Some(error),
            _ => None,
        }
    }
}

pub(super) fn field(area: &Area, name: &str, sql: &str) -> Result<(), String> {
    if name == "OID" || area.fields.values().any(|f| f.name == name) {
        Ok(())
    } else { Err(diagnostic("42S22", &format!("Несуществующее поле: {name}"), sql)) }
}

fn predicate(p: &Predicate, area: &Area, schema: &Schema, sql: &str) -> Result<(), String> {
    match p {
        Predicate::UnknownFunction {fields, ..} => {
            for name in fields { field(area, name, sql)?; }
            Ok(())
        }
        Predicate::And(a,b) | Predicate::Or(a,b) | Predicate::Between(a,b,_) => {
            predicate(a, area, schema, sql)?;
            predicate(b, area, schema, sql)
        }
        Predicate::Not(p) => predicate(p, area, schema, sql),
        Predicate::InQuery(name, query) => {
            field(area, name, sql)?;
            validate(query, schema, sql)
        }
        Predicate::FieldContains {field: name, name_alias: true, ..} |
        Predicate::IsNull {field: name, name_alias: true, ..} => {
            if area.fields.contains_key(&1) { Ok(()) }
            else { Err(diagnostic("42S22", &format!("Несуществующее поле: {name}"), sql)) }
        }
        Predicate::Compare {field: name, ..} | Predicate::IsNull {field: name, ..} |
        Predicate::Link {field: name, ..} | Predicate::Text {field: name, ..} |
        Predicate::Set {field: name, ..} | Predicate::FieldContains {field: name, ..} => field(area, name, sql),
        _ => Ok(()),
    }
}

/// Native binds names at prepare time, including empty-result queries. This
/// examines only the shared schema; it does not execute a query or open records.
pub(super) fn validate(query: &Select, schema: &Schema, sql: &str) -> Result<(), String> {
    let area = schema.area(&query.area).ok_or_else(||
        diagnostic("42S02", &format!("Несуществующая таблица: {}", query.area), sql))?;
    for column in &query.projection.0 {
        if column.is_field() && column.definition(area).is_none() {
            return Err(diagnostic("42S22", &format!("Несуществующее поле: {}", column.name()), sql));
        }
    }
    predicate(&query.predicate, area, schema, sql)?;
    for (i, (name, _)) in query.order.iter().enumerate() {
        if name.eq_ignore_ascii_case("OID") {
            return Err(diagnostic("42S22", &format!("Несуществующее поле сортировки: {name}"), sql));
        }
        use super::sql::OrderKind;
        match query.order_kinds.get(i).unwrap_or(&OrderKind::Field) {
            OrderKind::Name if !area.fields.contains_key(&1) =>
                return Err(diagnostic("42S22", &format!("Несуществующее поле сортировки: {name}"), sql)),
            OrderKind::Field => field(area, name, sql)?,
            _ => {}
        }
    }
    Ok(())
}
