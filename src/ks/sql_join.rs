//! Multi-area equijoins and K-SQL UNION JOIN result cursors.
//! Local predicates still use the ordinary SQL parser and native indexes.
use super::{
    database::DatabaseHost,
    host::{Column, ColumnValues, JoinState, Projection, QueryData},
    sql::{self, OrderKind, Predicate, Token},
    sql_errors,
};
use crate::db::{
    fields::{Record, Value},
    schema::{Area, Schema},
};
use std::collections::{BTreeMap, BTreeSet};
use sql_errors::Issue;

#[derive(Clone, Debug)]
struct Ref {
    area: usize,
    field: String,
    span: std::ops::Range<usize>,
    quoted: bool,
}

impl Ref {
    fn keyword(&self, name: &str) -> bool {
        !self.quoted && self.field == name
    }

    fn kind(&self, area: &Area) -> Result<u16, String> {
        if self.keyword("OID") {
            return Ok(0);
        }
        area.fields
            .values()
            .find(|f| f.name == self.field)
            .map(|f| f.kind)
            .ok_or_else(|| "unknown join field".into())
    }
}
#[derive(Clone, Debug)]
pub struct Join {
    areas: Vec<String>,
    unions: usize,
    columns: Vec<(usize, Column)>,
    labels: Vec<(usize, String)>,
    local: Vec<Local>,
    edges: Vec<(Ref, Ref)>,
    disjunction: Option<String>,
    order: Vec<Order>,
}

#[derive(Clone, Debug)]
struct Order {
    area: usize,
    field: String,
    kind: OrderKind,
    descending: bool,
}
fn kw(t: &Token, word: &str) -> bool {
    t.0 == 'w' && t.1 == word
}
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn text(tokens: &[Token]) -> String {
    // A local predicate is parsed again after stripping the table qualifier.
    // Preserve compound operators accepted by the lexer. Inserting a space
    // inside >=, <= or <> would change the grammar of a valid join.
    let mut out = String::new();
    let mut previous = None;
    for token in tokens {
        let combined = matches!(
            (previous, token.0),
            (Some('<'), '=' | '>') | (Some('>'), '=')
        );
        if previous.is_some() && !combined {
            out.push(' ');
        }
        match token.0 {
            '"' => out.push_str(&quoted(&token.1)),
            '\'' => {
                out.push('\'');
                out.push_str(&token.1.replace('\'', "''"));
                out.push('\'');
            }
            _ => out.push_str(&token.1),
        }
        previous = Some(token.0);
    }
    out
}
fn strip(mut t: &[Token]) -> &[Token] {
    while t.first().is_some_and(|t| t.0 == '(') && t.last().is_some_and(|t| t.0 == ')') {
        let mut depth = 0;
        let mut encloses = true;
        for (i, x) in t.iter().enumerate() {
            if x.0 == '(' {
                depth += 1;
            } else if x.0 == ')' {
                depth -= 1;
            }
            if depth == 0 && i + 1 < t.len() {
                encloses = false;
                break;
            }
        }
        if !encloses {
            break;
        }
        t = &t[1..t.len() - 1];
    }
    t
}
fn split(t: &[Token], comma: bool) -> Result<Vec<&[Token]>, String> {
    if !comma {
        let mut depth = 0;
        for x in t {
            if x.0 == '(' {
                depth += 1;
            } else if x.0 == ')' {
                depth -= 1;
            }
            // OR has lower precedence than AND: keep its entire local tree.
            if depth == 0 && kw(x, "OR") {
                return Ok(vec![t]);
            }
        }
    }
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut between = false;
    for (i, x) in t.iter().enumerate() {
        if x.0 == '(' {
            depth += 1;
        } else if x.0 == ')' {
            depth -= 1;
        }
        if depth < 0 {
            return Err("unbalanced join expression".into());
        }
        if depth == 0 {
            if kw(x, "BETWEEN") {
                between = true;
            } else if kw(x, "AND") && between {
                between = false;
            } else if (comma && x.0 == ',') || (!comma && kw(x, "AND")) {
                if start == i {
                    return Err("empty join expression".into());
                }
                out.push(&t[start..i]);
                start = i + 1;
            }
        }
    }
    if depth != 0 || start == t.len() {
        return Err("incomplete join expression".into());
    }
    out.push(&t[start..]);
    Ok(out)
}
/// The result signature needs column names even without a mounted schema.
/// When binding a statement, unqualified attributes are resolved against
/// the first table in FROM that actually declares the field.
struct Scope<'a> {
    source: &'a str,
    schema: Option<&'a Schema>,
    names: &'a [String],
    aliases: &'a [(String, usize)],
    definitions: Vec<Option<&'a Area>>,
}

impl Scope<'_> {
    fn lookup(&self, name: &str) -> Option<usize> {
        self.aliases
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, i)| *i)
    }

    fn owner(&self, field: &str) -> Option<usize> {
        self.definitions
            .iter()
            .position(|area| area.is_some_and(|a| a.fields.values().any(|f| f.name == field)))
    }

    fn reference(&self, tokens: &[Token], projection: bool) -> Result<Ref, String> {
        let (qualifier, field) = match tokens {
            [a, dot, f] if dot.0 == '.' && a.is_identifier() => (Some(a.1.as_str()), f),
            [f] => (None, f),
            _ => return Err("join field reference expected".into()),
        };
        if !matches!(field.0, 'w' | '"') {
            return Err("SQL identifier expected".into());
        }
        let simple = kw(field, "OID") || kw(field, "OBJECT");
        let special = kw(field, "KODEKS_NAME") || kw(field, "FREETEXT_RANK");
        let area = match qualifier {
            Some(_) if special && projection => {
                return Err(sql_errors::unknown_qualifier(self.source, ".", None))
            }
            Some(_) if special => return Err(super::host::api_error(102, "")),
            Some(name) => self.lookup(name).ok_or_else(|| {
                if projection {
                    sql_errors::unknown_qualifier(
                        self.source,
                        name,
                        (!simple).then_some(field.1.as_str()),
                    )
                } else {
                    super::host::api_error(102, "")
                }
            })?,
            None if simple || special => {
                return Err(if projection {
                    sql_errors::unbound_pseudo(self.source, &field.1)
                } else {
                    super::host::api_error(102, "")
                });
            }
            None => self.owner(&field.1).unwrap_or(0),
        };
        Ok(Ref {
            area,
            field: field.1.clone(),
            span: field.span(),
            quoted: field.0 == '"',
        })
    }

    fn order(&self, item: sql::OrderItem) -> Result<Order, String> {
        let area = match (item.kind, item.qualifier) {
            (OrderKind::Name | OrderKind::Rank, _) => return Err(super::host::api_error(102, "")),
            (OrderKind::Number, _) => 0,
            (_, Some(name)) => self
                .lookup(&name)
                .ok_or_else(|| super::host::api_error(102, ""))?,
            (_, None) => self.owner(&item.field).unwrap_or(0),
        };
        if item.kind == OrderKind::Field
            && self.definitions[area]
                .is_some_and(|a| !a.fields.values().any(|f| f.name == item.field))
        {
            return Err(sql_errors::unknown_at(self.source, &item.field, item.span));
        }
        // A quoted numeric attribute is still an identifier. Numeric sort
        // ordinals instead produce an execution-time type error.
        Ok(Order {
            area,
            field: item.field,
            kind: item.kind,
            descending: item.descending,
        })
    }
}

#[derive(Clone, Debug, Default)]
struct Local {
    sql: String,
    predicate: Option<Predicate>,
}

impl Local {
    fn push(&mut self, condition: String, predicate: Predicate) {
        if !self.sql.is_empty() {
            self.sql.push_str(" AND ");
        }
        self.sql.push('(');
        self.sql.push_str(&condition);
        self.sql.push(')');
        self.predicate = Some(match self.predicate.take() {
            None => predicate,
            Some(p) => Predicate::And(Box::new(p), Box::new(predicate)),
        });
    }
}

fn conditions(
    t: &[Token],
    scope: &Scope<'_>,
    local: &mut [Local],
    edges: &mut Vec<(Ref, Ref)>,
    disjunction: &mut Option<String>,
    depth: usize,
) -> Result<(), String> {
    if depth > 32 { return Err("SQL nesting limit".into()); }
    let t = strip(t);
    let parts = split(t, false)?;
    if parts.len() > 1 {
        for part in parts {
            conditions(part, scope, local, edges, disjunction, depth + 1)?;
        }
        return Ok(());
    }
    if t.len() == 7 && t[3].0 == '=' && t[1].0 == '.' && t[5].0 == '.' {
        let a = scope.reference(&t[..3], false)?;
        let b = scope.reference(&t[4..], false)?;
        if a.area != b.area {
            edges.push((a, b));
            return Ok(());
        }
    }
    // Keep original offsets for errors in local predicates. Qualifiers in
    // nested SELECTs belong to their own scope and must remain untouched.
    let mut names = BTreeSet::new();
    let mut tokens = Vec::with_capacity(t.len());
    let mut at = 0;
    while at < t.len() {
        if t[at].0 == '(' && t.get(at + 1).is_some_and(|x| kw(x, "SELECT")) {
            let mut depth = 1;
            tokens.push(t[at].clone());
            at += 1;
            while at < t.len() && depth != 0 {
                if t[at].0 == '(' {
                    depth += 1;
                }
                if t[at].0 == ')' {
                    depth -= 1;
                }
                tokens.push(t[at].clone());
                at += 1;
            }
            continue;
        }
        if t.get(at + 1).is_some_and(|x| x.0 == '.') {
            let reference = scope.reference(&t[at..(at + 3).min(t.len())], false)?;
            names.insert(reference.area);
            at += 2;
        } else if t[at].0 == 'w'
            && matches!(
                t[at].1.as_str(),
                "OID" | "OBJECT" | "KODEKS_NAME" | "FREETEXT_RANK"
            )
        {
            return Err(super::host::api_error(102, ""));
        } else if t[at].is_identifier() && !t.get(at + 1).is_some_and(|x| x.0 == '(') {
            if let Some(area) = scope.owner(&t[at].1) {
                names.insert(area);
            }
        }
        tokens.push(t[at].clone());
        at += 1;
    }
    if names.len() > 1 {
        // An OR spanning sources cannot be pushed into one input. Bind
        // each arm in its own scope before reporting the execution error.
        // A missing field is still an immediate prepare-time error.
        let mut level = 0;
        let mut arms = Vec::new();
        let mut start = 0;
        for (i, token) in t.iter().enumerate() {
            if token.0 == '(' { level += 1; }
            if token.0 == ')' { level -= 1; }
            if level == 0 && kw(token, "OR") {
                arms.push(&t[start..i]);
                start = i + 1;
            }
        }
        if arms.is_empty() {
            return Err("join predicates across areas require an equality joined with AND".into());
        }
        arms.push(&t[start..]);
        let mut simple_error = None;
        // An OR of joined expressions is bound by input (FROM order).
        // For a single input the expression stack yields the last failure
        // first. Keep the arm order for disjoint, unjoined input cursors.
        let mut joined_error: Option<(usize, String)> = None;
        let mut direct_edge = false;
        for arm in arms {
            let mut inputs = vec![Local::default(); local.len()];
            let mut connections = Vec::new();
            let mut error = None;
            conditions(arm, scope, &mut inputs, &mut connections, &mut error, depth + 1)?;
            for (l, r) in &connections {
                for field in [l, r] {
                    if scope.definitions[field.area].is_some_and(|a| field.kind(a).is_err()) {
                        return Err(sql_errors::unknown_at(scope.source, &field.field, field.span.clone()));
                    }
                }
            }
            if let Some(schema) = scope.schema {
                let mut count = 0;
                let mut failed_input = usize::MAX;
                for (i, input) in inputs.into_iter().enumerate() {
                    let Some(predicate) = input.predicate else { continue };
                    count += 1;
                    let query = sql::Select {
                        area: scope.names[i].clone(), predicate,
                        projection: Projection::new(vec![Column::Oid]),
                        distinct: false, order: Vec::new(), order_kinds: Vec::new(),
                    };
                    let invalid = sql_errors::validate(&query, schema, scope.source)?;
                    if error.is_none() && invalid.is_some() {
                        failed_input = i;
                        error = invalid;
                    }
                }
                if connections.is_empty() && count <= 1 {
                    simple_error = simple_error.or(error);
                } else {
                    direct_edge |= count == 0 && connections.len() == 1;
                    if let Some(reason) = error {
                        if joined_error.as_ref().is_none_or(|(i, _)| failed_input <= *i) {
                            joined_error = Some((failed_input, reason));
                        }
                    }
                }
            }
        }
        *disjunction = Some(simple_error.or_else(|| joined_error.map(|(_, e)| e)).unwrap_or_else(|| {
            if direct_edge { super::host::api_error(604, "") }
            else { sql_errors::disjoint_or(scope.source) }
        }));
        return Ok(());
    }
    let area = names.first().copied().unwrap_or(0);
    let condition = text(&tokens);
    let predicate = sql::local_predicate(scope.source, tokens, &scope.names[area])?;
    local[area].push(condition, predicate);
    Ok(())
}
pub(super) fn parse(sql_text: &str, schema: Option<&Schema>) -> Result<Option<Join>, String> {
    parse_tokens(sql_text, &sql::tokenize(sql_text)?, schema)
}

// K-SQL accepts explicit JOIN modifiers in the FROM list. The linking
// conditions are predicates in WHERE. Preserve the original spans: changing
// JOIN into a comma in the SQL text would move all subsequent diagnostics.
fn join_word(t: &Token) -> bool {
    t.0 == 'w' && matches!(t.1.as_str(),
        "JOIN" | "LEFT" | "RIGHT" | "FULL" | "INNER" | "CROSS" | "UNION")
}

fn sources<'a>(
    sql: &str,
    tokens: &'a [Token],
    from: usize,
    end: usize,
    schema: Option<&Schema>,
) -> Result<(Vec<&'a [Token]>, usize), String> {
    let mut result = Vec::new();
    let mut unions = 0;
    let mut i = from + 1;
    let error = |at: usize, issue| {
        let span = tokens.get(at).map(Token::span).unwrap_or_else(|| {
            let pos = tokens[at - 1].span().start;
            pos..pos
        });
        sql_errors::syntax(sql, span, issue)
    };
    loop {
        let start = i;
        let table = tokens.get(i).filter(|t| i < end && t.is_identifier())
            .ok_or_else(|| error(i, Issue::MissingTable))?;
        if schema.is_some_and(|s| s.area(&table.1).is_none()) {
            return Err(sql_errors::unknown_table(sql, &table.1, table.span()));
        }
        i += 1;
        if i < end && kw(&tokens[i], "AS") {
            i += 1;
            if i >= end || !tokens[i].is_identifier() {
                return Err(error(i, Issue::MissingAlias));
            }
            i += 1;
        }
        result.push(&tokens[start..i]);
        if i == end {
            return Ok((result, unions));
        }
        if tokens[i].0 == ',' {
            i += 1;
            continue;
        }
        if !join_word(&tokens[i]) {
            return Err(error(i, Issue::EmptyName));
        }
        if !kw(&tokens[i], "JOIN") {
            let outer = matches!(tokens[i].1.as_str(), "LEFT" | "RIGHT" | "FULL");
            unions += usize::from(kw(&tokens[i], "UNION"));
            i += 1;
            if outer && i < end && kw(&tokens[i], "OUTER") {
                i += 1;
            }
            if i >= end || !kw(&tokens[i], "JOIN") {
                return Err(error(i, Issue::MissingJoin));
            }
        }
        i += 1;
    }
}

pub(super) fn parse_tokens(
    sql_text: &str,
    tokens: &[Token],
    schema: Option<&Schema>,
) -> Result<Option<Join>, String> {
    let t = if tokens.last().is_some_and(|t| t.0 == ';') {
        &tokens[..tokens.len() - 1]
    } else {
        tokens
    };
    let mut depth = 0;
    let mut from = None;
    let mut where_at = None;
    let mut order = None;
    let mut multiple = false;
    for (i, x) in t.iter().enumerate() {
        if x.0 == '(' {
            depth += 1;
        } else if x.0 == ')' {
            depth -= 1;
        }
        if depth == 0 {
            if from.is_none() && kw(x, "FROM") {
                from = Some(i);
            } else if from.is_none() {
                continue;
            } else if kw(x, "SELECT") {
                // A second SELECT is never another FROM clause of this query.
                break;
            } else if (x.0 == ',' || join_word(x)) && where_at.is_none() && order.is_none() {
                multiple = true;
            } else if kw(x, "WHERE") {
                where_at = Some(i);
            } else if kw(x, "ORDER") {
                order = Some(i);
            }
        }
    }
    // Do not turn a single-table diagnostic (for example an invalid
    // alias) into a host failure in this separate multi-table parser.
    if !multiple {
        return Ok(None);
    }
    if t.iter().any(|t| t.0 == ';') {
        return Err("multiple SQL statements are not supported".into());
    }
    let Some(from) = from else { return Ok(None) };
    if where_at.is_some_and(|at| at <= from)
        || order.is_some_and(|at| at <= from || where_at.is_some_and(|w| at <= w))
    {
        return Err("invalid SQL clause order".into());
    }
    let end_from = where_at.or(order).unwrap_or(t.len());
    if !t.first().is_some_and(|t| kw(t, "SELECT")) {
        return Err("join requires SELECT".into());
    }
    let (table_tokens, unions) = sources(sql_text, t, from, end_from, schema)?;
    if !(2..=4).contains(&table_tokens.len()) {
        return Err("joins support two to four areas".into());
    }
    let mut areas = Vec::new();
    let mut aliases = Vec::new();
    for part in table_tokens {
        let (area, alias) = match part {
            [a] if matches!(a.0, 'w' | '"') => (&a.1, &a.1),
            [a, as_word, b]
                if matches!(a.0, 'w' | '"') && kw(as_word, "AS") && matches!(b.0, 'w' | '"') =>
            {
                (&a.1, &b.1)
            }
            _ => return Err("named area with optional AS alias expected".into()),
        };
        if aliases.iter().any(|(a, _)| a == alias) {
            return Err("duplicate join alias".into());
        }
        aliases.push((alias.clone(), areas.len()));
        areas.push(area.clone());
    }
    // Native report scripts can retain the unaliased table name for the first
    // instance of a self join. Explicit aliases still take precedence.
    for (i, name) in areas.iter().enumerate() {
        if !aliases.iter().any(|(a, _)| a == name) {
            aliases.push((name.clone(), i));
        }
    }
    let scope = Scope {
        source: sql_text,
        schema,
        names: &areas,
        aliases: &aliases,
        definitions: areas
            .iter()
            .map(|name| schema.and_then(|s| s.area(name)))
            .collect(),
    };
    // Bind WHERE before the projection, including invalid qualifiers.
    let mut local = vec![Local::default(); areas.len()];
    let mut edges = Vec::new();
    let mut disjunction = None;
    let start = where_at.ok_or_else(|| sql_errors::syntax(
        sql_text, t[end_from - 1].span(), Issue::Join,
    ))?;
    conditions(
        &t[start + 1..order.unwrap_or(t.len())],
        &scope,
        &mut local,
        &mut edges,
        &mut disjunction,
        0,
    )?;
    let mut columns = Vec::new();
    let mut labels = Vec::new();
    // Joined results retain each matching tuple of OIDs, even for DISTINCT
    // with identical projected cells. Do not apply single-area grouping here.
    let mut fields = &t[1..from];
    if fields
        .first()
        .is_some_and(|v| kw(v, "ALL") || kw(v, "DISTINCT"))
    {
        fields = &fields[1..];
    }
    for part in split(fields, true)? {
        let part = match part {
            [expr @ .., as_token, label] if kw(as_token, "AS") => {
                labels.push((columns.len(), label.alias_name()?));
                expr
            }
            _ => part,
        };
        let annotation = part.first().is_some_and(|t| kw(t, "ANNOTATION"))
            && part.get(1).is_some_and(|t| t.0 == '(')
            && part.last().is_some_and(|t| t.0 == ')');
        let r = scope.reference(
            if annotation {
                &part[2..part.len() - 1]
            } else {
                part
            },
            true,
        )?;
        if annotation && !r.keyword("OBJECT") {
            return Err("ANNOTATION requires OBJECT".into());
        }
        let column = if annotation {
            Column::Annotation
        } else if r.keyword("OBJECT") {
            Column::Object
        } else if r.keyword("OID") {
            Column::Oid
        } else {
            Column::Field(r.field)
        };
        columns.push((r.area, column));
    }
    if columns.len() > sql::MAX_COLUMNS {
        return Err("SQL column limit".into());
    }
    let mut ordering = Vec::new();
    if let Some(at) = order {
        sql::join_order(sql_text, &t[at..], |item| {
            ordering.push(scope.order(item)?);
            Ok(())
        })?;
    }
    Ok(Some(Join {
        areas,
        unions,
        columns,
        labels,
        local,
        edges,
        disjunction,
        order: ordering,
    }))
}
impl Join {
    pub(super) fn validate(
        &self,
        schema: &Schema,
        sql_text: &str,
    ) -> Result<Option<String>, String> {
        // WHERE names bind before the SELECT list. The span identifies
        // the failing occurrence even if the name is repeated in a projection.
        for (a, b) in &self.edges {
            for r in [a, b] {
                if let Some(area) = schema.area(&self.areas[r.area]) {
                    if r.kind(area).is_err() {
                        return Err(super::sql_errors::unknown_at(
                            sql_text,
                            &r.field,
                            r.span.clone(),
                        ));
                    }
                }
            }
        }
        let mut deferred = None;
        for i in 0..self.areas.len() {
            let projection = Projection::new(
                self.columns
                    .iter()
                    .filter(|(a, _)| *a == i)
                    .map(|(_, column)| column.clone())
                    .collect(),
            );
            let mut query = sql::Select {
                area: self.areas[i].clone(),
                predicate: self.local[i].predicate.clone().unwrap_or(Predicate::All),
                distinct: false,
                projection,
                order: Vec::new(),
                order_kinds: Vec::new(),
            };
            for r in self.order.iter().filter(|r| r.area == i) {
                query.order.push((r.field.clone(), r.descending));
                query.order_kinds.push(r.kind);
            }
            // Later areas may still contain a prepare-time name error.
            let error = sql_errors::validate(&query, schema, sql_text)?;
            deferred = deferred.or(error);
        }
        Ok(deferred.or_else(|| self.disjunction.clone()))
    }
    pub fn signature(&self) -> sql::Select {
        let mut projection = Projection::new(self.columns.iter().map(|(_, c)| c.clone()).collect());
        for (index, label) in &self.labels {
            projection.set_label(*index, label.clone());
        }
        sql::Select {
            area: self.areas[0].clone(),
            projection,
            distinct: false,
            predicate: sql::Predicate::All,
            order: Vec::new(),
            order_kinds: Vec::new(),
        }
    }
    fn query(&self, area: usize, extra: Option<String>, columns: &str) -> String {
        let mut conditions = Vec::new();
        if !self.local[area].sql.is_empty() {
            conditions.push(self.local[area].sql.clone());
        }
        if let Some(extra) = extra {
            conditions.push(extra);
        }
        format!(
            "SELECT {columns} FROM {}{}",
            quoted(&self.areas[area]),
            if conditions.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", conditions.join(" AND "))
            }
        )
    }
    pub fn execute<H: DatabaseHost + ?Sized>(
        &self,
        host: &H,
        scope: u32,
        sql_text: &str,
        cursor: bool,
    ) -> Result<QueryData, String> {
        if let Some(error) = &self.disjunction { return Err(error.clone()); }
        let schema = host.shared_schema(scope)?;
        let areas = self
            .areas
            .iter()
            .map(|name| schema.area(name).ok_or("join area absent"))
            .collect::<Result<Vec<_>, _>>()?;
        let mut incompatible = false;
        for (a, b) in &self.edges {
            match (a.kind(areas[a.area])?, b.kind(areas[b.area])?) {
                (0, 5) | (5, 0) | (1, 1) | (2, 2) | (3, 3) | (12, 12) | (13, 13) => (),
                // Two link columns open the source cursors, but cannot be
                // compared when the caller actually asks for a pair.
                (5, 5) => incompatible = true,
                _ => return Err(super::sql_errors::join_type_error(sql_text)),
            }
        }
        // An invalid comparison fails at execute(), even on empty inputs.
        // Two links are valid here: a union never attempts pair comparison.
        if self.unions != 0 {
            return self.union_rows(host, scope, &areas, cursor);
        }
        let cost = |i: usize| -> Result<u32, String> {
            let p = self.local[i]
                .predicate
                .as_ref()
                .unwrap_or(&Predicate::All)
                .without_subqueries()
                .bind(areas[i])?;
            // A bounded date interval is a better driver than a common category.
            let bounds = self.local[i].sql.matches(" >= ").count()
                + self.local[i].sql.matches(" <= ").count()
                + self.local[i].sql.matches(" < ").count()
                + self.local[i].sql.matches(" > ").count();
            Ok(
                if p.index_cost() > 0 && (bounds >= 2 || self.local[i].sql.contains(" BETWEEN ")) {
                    1
                } else {
                    p.index_cost()
                },
            )
        };
        let costs = (0..areas.len()).map(cost).collect::<Result<Vec<_>, _>>()?;
        let driver = (0..areas.len()).min_by_key(|i| costs[*i]).unwrap();
        // A filtered-out join and an empty source produce different
        // execute() results. Check the sources only on the empty path.
        let empty = |state: JoinState, present: &[bool]| -> Result<QueryData, String> {
            let mut data = QueryData {
                area: Some(areas[0].id),
                ..Default::default()
            };
            for (i, area) in areas.iter().enumerate() {
                if present[i] {
                    continue;
                }
                let sql = self.query(i, None, "OID");
                let live = if self.local[i].sql.is_empty() {
                    host.has_area_row(scope, area.id, &sql)?
                } else {
                    !host.query(scope, &sql)?.is_empty()
                };
                if !live {
                    return Ok(data);
                }
            }
            data.join = state;
            Ok(data)
        };
        let mut present = vec![false; areas.len()];
        if incompatible {
            return empty(JoinState::IncompatibleFields, &present);
        }
        let ids = host.query(scope, &self.query(driver, None, "OID"))?;
        if ids.is_empty() {
            return Ok(QueryData {
                area: Some(areas[0].id),
                ..Default::default()
            });
        }
        present[driver] = true;
        if ids.len() > sql::MAX_SQL_ROWS {
            return Err("SQL join driver limit".into());
        }
        let mut records = vec![BTreeMap::new(); areas.len()];
        let mut pairs = BTreeSet::new();
        for id in ids {
            crate::execution::check()?;
            let record = host
                .read_projection(scope, id, &[])?
                .ok_or("join driver record missing")?;
            records[driver].insert(id, self.compact(record, driver, areas[driver]));
            let mut pair = vec![0; areas.len()];
            pair[driver] = id;
            pairs.insert(pair);
        }
        let mut visited = BTreeSet::from([driver]);
        let mut link_count = 0usize;
        while visited.len() < areas.len() {
            let edge = self
                .edges
                .iter()
                .filter_map(|(a, b)| {
                    if visited.contains(&a.area) && !visited.contains(&b.area) {
                        Some((a, b))
                    } else if visited.contains(&b.area) && !visited.contains(&a.area) {
                        Some((b, a))
                    } else {
                        None
                    }
                })
                .min_by_key(|(_, other)| costs[other.area]);
            let Some((dr, ot)) = edge else {
                let other = (0..areas.len())
                    .filter(|i| !visited.contains(i))
                    .min_by_key(|i| costs[*i])
                    .unwrap();
                let ids = host.query(scope, &self.query(other, None, "OID"))?;
                if pairs
                    .len()
                    .checked_mul(ids.len())
                    .map_or(true, |n| n > sql::MAX_SQL_ROWS)
                {
                    return Err("SQL cross product row limit".into());
                }
                if ids.is_empty() {
                    return Ok(QueryData {
                        area: Some(areas[0].id),
                        ..Default::default()
                    });
                }
                present[other] = true;
                for id in &ids {
                    let r = host
                        .read_projection(scope, *id, &[])?
                        .ok_or("join record missing")?;
                    records[other].insert(*id, self.compact(r, other, areas[other]));
                }
                pairs = pairs
                    .into_iter()
                    .flat_map(|pair| {
                        ids.iter().map(move |id| {
                            let mut p = pair.clone();
                            p[other] = *id;
                            p
                        })
                    })
                    .collect();
                visited.insert(other);
                continue;
            };
            let other = ot.area;
            let rows = pairs.into_iter().collect::<Vec<_>>();
            let mut by_key = BTreeMap::<JoinValue, Vec<usize>>::new();
            for (index, pair) in rows.iter().enumerate() {
                let id = pair[dr.area];
                for key in links(id, &records[dr.area][&id], dr, areas[dr.area])? {
                    link_count += 1;
                    if link_count > sql::MAX_INDEX_CANDIDATES {
                        return Err("SQL join link limit".into());
                    }
                    by_key.entry(key).or_default().push(index);
                }
            }
            let mut others = BTreeSet::new();
            // Keep direct index lookups for OIDs, links and text. Numeric
            // strings, calendar fields and decimals must compare as stored
            // values, without a lossy conversion through an SQL literal.
            if !by_key.is_empty() && matches!(ot.kind(areas[other])?, 0 | 2 | 5) {
                let target = if ot.keyword("OID") {
                    "OID".to_owned()
                } else {
                    quoted(&ot.field)
                };
                let keys = by_key
                    .keys()
                    .map(JoinValue::literal)
                    .collect::<Result<Vec<_>, _>>()?;
                for chunk in keys.chunks(128) {
                    let extra = format!("{target} IN ({})", chunk.join(","));
                    others.extend(host.query(scope, &self.query(other, Some(extra), "OID"))?);
                    if others.len() > sql::MAX_SQL_ROWS {
                        return Err("SQL join candidate limit".into());
                    }
                }
            } else if !by_key.is_empty() {
                let ids = host.query(scope, &self.query(other, None, "OID"))?;
                if ids.is_empty() {
                    return Ok(QueryData {
                        area: Some(areas[0].id),
                        ..Default::default()
                    });
                }
                if ids.len() > sql::MAX_SQL_ROWS {
                    return Err("SQL join candidate limit".into());
                }
                others.extend(ids);
            }
            present[other] = !others.is_empty();
            pairs = BTreeSet::new();
            for id in others {
                crate::execution::check()?;
                let record = host
                    .read_projection(scope, id, &[])?
                    .ok_or("join record missing")?;
                for key in links(id, &record, ot, areas[other])? {
                    if let Some(drivers) = by_key.get(&key) {
                        for index in drivers {
                            let mut pair = rows[*index].clone();
                            pair[other] = id;
                            pairs.insert(pair);
                            if pairs.len() > sql::MAX_SQL_ROWS {
                                return Err("SQL join row limit".into());
                            }
                        }
                    }
                }
                records[other].insert(id, self.compact(record, other, areas[other]));
            }
            if pairs.is_empty() {
                return empty(JoinState::NoMatches, &present);
            }
            visited.insert(other);
        }
        // Redundant equality edges can filter the remaining tuples. Do
        // not silently convert a decoding error into an empty result.
        let mut filtered = Vec::with_capacity(pairs.len());
        'pair: for pair in pairs {
            for (a, b) in &self.edges {
                let av = links(
                    pair[a.area],
                    &records[a.area][&pair[a.area]],
                    a,
                    areas[a.area],
                )?;
                let bv = links(
                    pair[b.area],
                    &records[b.area][&pair[b.area]],
                    b,
                    areas[b.area],
                )?;
                if !av.iter().any(|key| bv.contains(key)) {
                    continue 'pair;
                }
            }
            filtered.push(pair);
        }
        let mut pairs = filtered;
        if pairs.is_empty() {
            return empty(JoinState::NoMatches, &present);
        }
        self.sort_pairs(host, scope, &areas, &records, driver, &mut pairs)?;
        let mut projected = vec![BTreeMap::new(); areas.len()];
        for area in 0..areas.len() {
            let needed = self
                .columns
                .iter()
                .filter(|(a, _)| *a == area)
                .map(|(_, c)| c.clone())
                .collect::<Vec<_>>();
            if !needed.iter().any(|c| matches!(c, Column::Field(_))) {
                continue;
            }
            let columns = needed
                .iter()
                .map(|c| match c {
                    Column::Object => "OBJECT".into(),
                    Column::Annotation => "ANNOTATION(OBJECT)".into(),
                    Column::Oid => "OID".into(),
                    Column::Field(n) => quoted(n),
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
                .join(",");
            let ids = pairs
                .iter()
                .map(|p| p[area])
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            for chunk in ids.chunks(128) {
                let q = format!(
                    "SELECT {columns} FROM {} WHERE OID IN ({})",
                    quoted(&self.areas[area]),
                    chunk
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                );
                let data = host.select(scope, &q)?;
                for (id, row) in data.oids.into_iter().zip(data.cells) {
                    projected[area].insert(id, row);
                }
            }
        }
        let mut cells = Vec::new();
        let mut bytes = 0usize;
        for pair in &pairs {
            let mut positions = vec![0usize; areas.len()];
            let mut row = Vec::new();
            for (area, c) in &self.columns {
                let value = match c {
                    Column::Object | Column::Oid | Column::Annotation => {
                        ColumnValues::IdentityOid(pair[*area])
                    }
                    Column::Field(_) => projected[*area]
                        .get(&pair[*area])
                        .and_then(|r| r.get(positions[*area]))
                        .ok_or("join projection missing")?
                        .clone(),
                    _ => unreachable!(),
                };
                positions[*area] += 1;
                bytes += cell_bytes(&value);
                if bytes > 4 * 1024 * 1024 {
                    return Err("SQL join result byte limit".into());
                }
                row.push(value);
            }
            cells.push(row);
        }
        Ok(QueryData {
            area: Some(areas[0].id),
            oids: pairs.iter().map(|p| p[0]).collect(),
            cells,
            ..Default::default()
        })
    }
    // UNION JOIN combines the independently filtered lists of identities.
    // Projection aliases bind column definitions, but each getter reads the
    // current document, regardless of which list supplied it. Equijoin edges
    // therefore do not constrain pairs of records in this path.
    fn union_rows<H: DatabaseHost + ?Sized>(
        &self,
        host: &H,
        scope: u32,
        areas: &[&Area],
        cursor: bool,
    ) -> Result<QueryData, String> {
        let mut data = QueryData {
            area: Some(areas[0].id),
            ..Default::default()
        };
        let mut members = BTreeMap::new();
        for (i, &area) in areas.iter().enumerate() {
            let ids = host.query(scope, &self.query(i, None, "OID"))?;
            if ids.is_empty() {
                return Ok(data);
            }
            for id in ids {
                crate::execution::check()?;
                members.entry(id).or_insert(area);
                if members.len() > sql::MAX_SQL_ROWS {
                    return Err("SQL join row limit".into());
                }
            }
        }
        if self.unions + 1 != areas.len() {
            data.join = JoinState::MixedUnion;
            return Ok(data);
        }
        if self.order.len() > 1 {
            data.join = JoinState::UnionMultiOrder;
            return Ok(data);
        }
        let order = self.order.first();
        data.oids = host.union_positions(
            scope,
            &members,
            order.map(|key| key.field.as_str()),
            order.is_some_and(|key| key.descending),
        )?;
        if cursor && areas.iter().all(|area| area.id == areas[0].id) {
            return Ok(data);
        }
        let fields: Vec<_> = self.columns.iter().map(|(source, column)| {
            column.definition(areas[*source]).map(|f| (f.id, f.kind))
        }).collect();
        let source = |id: &u32| members.get(id).map(|area| area.id)
            .ok_or("SQL union member missing");
        if cursor {
            data.union = Some(super::host::UnionLayout {
                fields,
                areas: data.oids.iter().map(source).collect::<Result<_, _>>()?,
            });
        } else if fields.iter().any(Option::is_some) {
            if data.oids.len() > sql::MAX_SQL_ROWS {
                return Err("SQL join row limit".into());
            }
            let mut bytes = 0usize;
            for oid in &data.oids {
                let row = host.project_row(scope, *oid, source(oid)?, &fields)?;
                bytes += row.iter().map(cell_bytes).sum::<usize>();
                if bytes > 4 * 1024 * 1024 {
                    return Err("SQL join result byte limit".into());
                }
                data.cells.push(row);
            }
        }
        Ok(data)
    }

    // The join walks one ordered cursor per participating area. In particular
    // a repeated link in the leading key can make an OID reappear later.
    // Rank only surviving identities, then expand the matching tuples by
    // cursor position, never by a cartesian product of unrelated records.
    fn sort_pairs<H: DatabaseHost + ?Sized>(
        &self,
        host: &H,
        scope: u32,
        areas: &[&Area],
        records: &[BTreeMap<u32, Record>],
        driver: usize,
        pairs: &mut Vec<Vec<u32>>,
    ) -> Result<(), String> {
        // Candidates come from a BTreeSet of tuples in FROM order.
        if self.order.is_empty() {
            if driver != 0 {
                pairs.sort_by_key(|row| row[driver]);
            }
            return Ok(());
        }
        let mut cursors = Vec::new();
        for r in &self.order {
            if cursors.contains(&r.area) {
                continue;
            }
            cursors.push(r.area);
        }
        // Preserve the driving area's record order inside each equal group.
        if !cursors.contains(&driver) {
            cursors.push(driver);
        }
        for i in 0..areas.len() {
            if !cursors.contains(&i) {
                cursors.push(i);
            }
        }
        // A stable sort from the least significant cursor to the first
        // permits expansion in groups without retaining a key for every pair.
        let mut output = Vec::new();
        for &i in cursors.iter().rev() {
            let mut order = Vec::new();
            for r in self.order.iter().filter(|r| r.area == i) {
                let def = areas[i]
                    .fields
                    .values()
                    .find(|f| f.name == r.field && matches!(f.kind, 1 | 2 | 3 | 5 | 12 | 13))
                    .ok_or("join sort field absent or unsupported")?;
                order.push((Some(def.id), r.descending));
            }
            crate::execution::check()?;
            pairs.sort_by_key(|row| row[i]);
            // Restrict the inner walk to its outer position. A repeated
            // inner identity with no intervening matching tuple is skipped.
            pairs.dedup();
            if order.is_empty() {
                continue;
            }
            let mut grouped = BTreeMap::new();
            let mut live = Vec::new();
            for group in pairs.chunk_by(|a, b| a[i] == b[i]) {
                let id = group[0][i];
                grouped.insert(id, group);
                let record = records[i].get(&id).ok_or("join sort record missing")?;
                live.push((id, record.clone()));
            }
            for id in host.ordered_rows(scope, areas[i], &order, live)? {
                crate::execution::check()?;
                let rows = grouped.get(&id).ok_or("join sort position missing")?;
                if rows.len() > sql::MAX_SQL_ROWS - output.len() {
                    return Err("SQL join row limit".into());
                }
                output.extend_from_slice(rows);
            }
            std::mem::swap(pairs, &mut output);
            output.clear();
        }
        Ok(())
    }

    fn compact(&self, record: Record, area: usize, schema: &Area) -> Record {
        let names = self
            .edges
            .iter()
            .flat_map(|(a, b)| [a, b])
            .filter(|r| r.area == area)
            .map(|r| r.field.as_str())
            .chain(
                self.order
                    .iter()
                    .filter(|r| r.area == area)
                    .map(|r| r.field.as_str()),
            )
            .collect::<BTreeSet<_>>();
        let ids = schema
            .fields
            .values()
            .filter(|f| names.contains(f.name.as_str()))
            .map(|f| f.id)
            .collect::<BTreeSet<_>>();
        Record {
            area: record.area,
            flags: record.flags,
            fields: record
                .fields
                .iter()
                .filter(|f| ids.contains(&f.id))
                .cloned()
                .collect::<Vec<_>>()
                .into(),
        }
    }
}
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum JoinValue {
    Oid(u32),
    Text(String),
    Numeric(u64),
    Date([u8; 4]),
    Timestamp([u8; 8]),
    Decimal([u8; 34]),
}
impl JoinValue {
    fn literal(&self) -> Result<String, String> {
        match self {
            Self::Oid(id) => Ok(id.to_string()),
            Self::Text(text) => Ok(format!("'{}'", text.replace('\'', "''"))),
            _ => Err("no lossless SQL join literal for scalar".into()),
        }
    }
}

fn links(id: u32, record: &Record, r: &Ref, area: &Area) -> Result<Vec<JoinValue>, String> {
    if r.keyword("OID") {
        return Ok(vec![JoinValue::Oid(id)]);
    }
    let field = area
        .fields
        .values()
        .find(|f| f.name == r.field)
        .ok_or("join field absent")?;
    Ok(field_values(record, field)?.into_iter().collect())
}

// A scalar IN (SELECT ...) has the same comparison domain as an equality
// between two areas. In particular, numeric text and decimal slots must
// not be compared as display strings.
pub(crate) fn field_values(
    record: &Record,
    field: &crate::db::schema::Field,
) -> Result<BTreeSet<JoinValue>, String> {
    let mut values = BTreeSet::new();
    for f in record
        .fields
        .iter()
        .filter(|f| f.id == field.id && f.wire_type == field.kind)
    {
        let value = match &f.value {
            Value::Integer(id) => JoinValue::Oid(*id),
            Value::String(bytes) => {
                let text = crate::db::decode(bytes);
                if field.kind == 3 {
                    sql::numeric_sort_key(&text)
                        .map(JoinValue::Numeric)
                        .unwrap_or_else(|| JoinValue::Text(text.to_lowercase()))
                } else {
                    JoinValue::Text(text.to_lowercase())
                }
            }
            Value::Date(d) => JoinValue::Date(*d),
            Value::Timestamp(t) => JoinValue::Timestamp(*t),
            Value::Decimal(n) => {
                JoinValue::Decimal(super::runtime::decimal::SqlNumber::from_native(n)?.to_native())
            }
            _ => return Err("invalid join scalar".into()),
        };
        values.insert(value);
    }
    Ok(values)
}
fn cell_bytes(c: &ColumnValues) -> usize {
    match c {
        ColumnValues::Identity | ColumnValues::IdentityOid(_) => 4,
        ColumnValues::Strings(v) => v.iter().map(String::len).sum(),
        ColumnValues::Links(v) => v.len() * 4,
        ColumnValues::Dates(v) | ColumnValues::Timestamps(v) => v.len() * 8,
        ColumnValues::Decimals(v) => v.len() * 34,
        ColumnValues::StreamRef { .. } => 8,
    }
}
