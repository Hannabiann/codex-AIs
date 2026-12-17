//! Scalar expressions used in the SELECT list. The host evaluates them
//! when a getter reads a row. A missing marker in a predicate is different:
//! the cursor cannot even be opened until its value has been supplied.
use super::{Parser, Token};
use crate::db::schema::Area;
use crate::ks::{
    database::DatabaseHost,
    host::{api_error, ResultValue},
    runtime::decimal::{Decimal, SqlNumber},
    sql_values::{conversion, decimal, integer},
};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct Expression(Vec<Op>);

#[derive(Debug, Clone, PartialEq)]
enum Op {
    Integer(i32),
    Decimal(SqlNumber),
    Text(String),
    Oid,
    Field(String),
    Marker,
    Boolean(bool),
    Logic(Logic),
    Predicate(PredicateOp),
    Arithmetic(char),
    Function(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Logic {
    Not,
    And,
    Or,
}

// A predicate has a grammar in SELECT, but its result is not one of the
// JDBC value types. Keep the operation itself to preserve projection identity.
#[derive(Debug, Clone, PartialEq)]
enum PredicateOp {
    Compare(super::Comparison),
    IsNull,
    Like,
    Between,
    In(usize),
}

fn invalid() -> String {
    api_error(
        668,
        "Ошибка выполнения SQL 22003 \nНеверное арифметическое выражение",
    )
}
fn syntax() -> String {
    "SQL expression expected".to_owned()
}

impl Parser {
    /// Recognize literal-only predicates using the same operand grammar
    /// as the SELECT list. Leave comparisons with fields to the index binder.
    pub(super) fn constant_condition(&mut self) -> Result<Option<super::Predicate>, String> {
        let tail = &self.tokens[self.at + 1..];
        let Some(op) = tail.first() else {
            return Ok(None);
        };
        let candidate = match op.0 {
            '=' | '<' | '>' => {
                let skip = 1 + usize::from(tail.get(1).is_some_and(|t| matches!(t.0, '=' | '>')));
                tail.get(skip).is_some_and(|t| matches!(t.0, 'n' | '\''))
            }
            'w' => {
                matches!(op.1.as_str(), "IS" | "IN" | "BETWEEN")
                    || op.1 == "NOT"
                        && tail
                            .get(1)
                            .is_some_and(|t| matches!(t.1.as_str(), "IN" | "BETWEEN"))
            }
            _ => false,
        };
        if !candidate {
            return Ok(None);
        }
        let saved = self.at;
        let mut out = Vec::new();
        self.condition(&mut Vec::new(), &mut out, 0)?;
        if out
            .iter()
            .any(|v| matches!(v, Op::Field(_) | Op::Oid | Op::Function(_) | Op::Marker))
        {
            self.at = saved;
            return Ok(None);
        }
        let comparison = match out.last() {
            Some(Op::Predicate(PredicateOp::Compare(op))) => Some(*op),
            _ => None,
        };
        Ok(Some(super::Predicate::ConstantCondition { comparison }))
    }
    pub(super) fn is_expression(&self) -> bool {
        let tokens = &self.tokens[self.at..];
        let Some(first) = tokens.first() else {
            return false;
        };
        if matches!(first.0, 'n' | '\'' | '(' | '?') {
            return true;
        }
        if first.0 == 'w' {
            match first.1.as_str() {
                "ANNOTATION" => return false,
                "TRUE" | "FALSE" | "NOT" => return true,
                _ => {}
            }
        }
        let next = if tokens.get(1).is_some_and(|t| t.0 == '.') {
            3
        } else {
            1
        };
        tokens.get(next).is_some_and(|t| {
            matches!(t.0, '+' | '-' | '*' | '/' | '(' | '<' | '>' | '=')
                || t.0 == 'w'
                    && matches!(
                        t.1.as_str(),
                        "IS" | "IN" | "BETWEEN" | "LIKE" | "NOT" | "AND" | "OR"
                    )
        })
    }

    pub(super) fn expression(
        &mut self,
        qualifiers: &mut Vec<String>,
    ) -> Result<Arc<Expression>, String> {
        let mut out = Vec::new();
        self.logical(qualifiers, &mut out, 0)?;
        Ok(Arc::new(Expression(out)))
    }

    // SQL conditions bind less tightly than arithmetic. A bare TRUE,
    // FALSE or NOT is only valid at the start of a logical operand. A
    // parenthesized condition is parsed as an independent expression.
    fn logical(
        &mut self,
        q: &mut Vec<String>,
        out: &mut Vec<Op>,
        depth: usize,
    ) -> Result<(), String> {
        let mut more = false;
        loop {
            self.condition(q, out, depth)?;
            while self.kw("AND") {
                self.condition(q, out, depth)?;
                out.push(Op::Logic(Logic::And));
            }
            if more {
                out.push(Op::Logic(Logic::Or));
            }
            if !self.kw("OR") {
                return Ok(());
            }
            more = true;
        }
    }

    fn condition(
        &mut self,
        q: &mut Vec<String>,
        out: &mut Vec<Op>,
        depth: usize,
    ) -> Result<(), String> {
        if self.depth + depth > 32 {
            return Err("SQL nesting limit".into());
        }
        let mut negations = 0;
        while self.kw("NOT") {
            negations += 1;
        }
        if self.kw("TRUE") {
            out.push(Op::Boolean(true));
        } else if self.kw("FALSE") {
            out.push(Op::Boolean(false));
        } else {
            self.calc(q, out, 0, depth)?;
            if self
                .tokens
                .get(self.at)
                .is_some_and(|t| matches!(t.0, '=' | '<' | '>'))
            {
                let compare = self.comparison_operator()?;
                self.calc(q, out, 0, depth)?;
                out.push(Op::Predicate(PredicateOp::Compare(compare)));
            } else if self.kw("IS") {
                if self.kw("NOT") {
                    negations += 1;
                }
                if !self.kw("NULL") {
                    return Err(syntax());
                }
                out.push(Op::Predicate(PredicateOp::IsNull));
            } else {
                let invert = self.kw("NOT");
                if self.kw("IN") {
                    if !self.sym('(') {
                        return Err(syntax());
                    }
                    let mut count = 0;
                    loop {
                        self.calc(q, out, 0, depth + 1)?;
                        count += 1;
                        if self.sym(')') {
                            break;
                        }
                        if !self.sym(',') {
                            return Err(syntax());
                        }
                    }
                    out.push(Op::Predicate(PredicateOp::In(count)));
                } else if self.kw("BETWEEN") {
                    self.calc(q, out, 0, depth)?;
                    if !self.kw("AND") {
                        return Err(syntax());
                    }
                    self.calc(q, out, 0, depth)?;
                    out.push(Op::Predicate(PredicateOp::Between));
                } else if self.kw("LIKE") {
                    self.calc(q, out, 0, depth)?;
                    out.push(Op::Predicate(PredicateOp::Like));
                } else if invert {
                    return Err(syntax());
                }
                if invert {
                    negations += 1;
                }
            }
        }
        out.extend(std::iter::repeat_n(Op::Logic(Logic::Not), negations));
        Ok(())
    }

    // Postfix instructions keep left-associative chains off the call stack
    // during evaluation, cloning, cache lookup and drop.
    fn calc(
        &mut self,
        qualifiers: &mut Vec<String>,
        out: &mut Vec<Op>,
        min_precedence: u8,
        depth: usize,
    ) -> Result<(), String> {
        if self.depth + depth > 32 {
            return Err("SQL nesting limit".into());
        }
        let Token(kind, mut text) = self.tokens.get(self.at).ok_or_else(syntax)?.clone();
        self.at += 1;
        match kind {
            '?' => out.push(Op::Marker),
            '\'' => out.push(Op::Text(text)),
            'n' => {
                if !text.starts_with('-') && self.sym('.') {
                    let Some(Token('n', fraction)) = self.tokens.get(self.at) else {
                        return Err(syntax());
                    };
                    if fraction.starts_with('-') {
                        return Err(syntax());
                    }
                    self.at += 1;
                    text.push('.');
                    text.push_str(fraction);
                    out.push(Op::Decimal(
                        Decimal::parse(&text)
                            .and_then(SqlNumber::from_decimal)
                            .map_err(|_| syntax())?,
                    ));
                } else {
                    let n = text.parse::<i64>().map_err(|_| syntax())?;
                    if !((i32::MIN as i64)..=u32::MAX as i64).contains(&n) {
                        return Err(syntax());
                    }
                    out.push(Op::Integer(n as i32));
                }
            }
            '(' => {
                self.logical(qualifiers, out, depth + 1)?;
                if !self.sym(')') {
                    return Err("SQL closing parenthesis missing".into());
                }
            }
            'w' if matches!(
                text.as_str(),
                "TRUE"
                    | "FALSE"
                    | "NULL"
                    | "NOT"
                    | "OR"
                    | "AND"
                    | "IS"
                    | "IN"
                    | "FROM"
                    | "WHERE"
                    | "BETWEEN"
                    | "LIKE"
                    | "AS"
            ) =>
            {
                return Err(syntax())
            }
            'w' if self.sym('(') => {
                // Functions unknown to the SQL driver are diagnosed at the
                // getter, after checking the argument syntax and bindings.
                if !self.sym(')') {
                    loop {
                        self.calc(qualifiers, out, 0, depth + 1)?;
                        if self.sym(')') {
                            break;
                        }
                        if !self.sym(',') {
                            return Err(syntax());
                        }
                    }
                }
                out.push(Op::Function(text));
            }
            'w' | '"' => {
                let mut quoted = kind == '"';
                if self.sym('.') {
                    qualifiers.push(text);
                    quoted = self.tokens.get(self.at).is_some_and(|t| t.0 == '"');
                    text = self.id()?;
                }
                out.push(if !quoted && text == "OID" {
                    Op::Oid
                } else {
                    Op::Field(text)
                });
            }
            _ => return Err(syntax()),
        }
        while let Some(op) = self.tokens.get(self.at).map(|t| t.0) {
            let precedence = match op {
                '+' | '-' => 1,
                '*' | '/' => 2,
                _ => break,
            };
            if precedence < min_precedence {
                break;
            }
            self.at += 1;
            self.calc(qualifiers, out, precedence + 1, depth + 1)?;
            out.push(Op::Arithmetic(op));
        }
        Ok(())
    }
}

enum Scalar {
    Integer(i32),
    Decimal(SqlNumber),
    Text(String),
    Boolean(bool),
    Null,
}

impl Scalar {
    fn number(self) -> Result<SqlNumber, String> {
        match self {
            Self::Integer(n) => Decimal::parse(&n.to_string()).and_then(SqlNumber::from_decimal),
            Self::Decimal(d) => Ok(d),
            _ => Err(conversion("Number")),
        }
    }

    fn arithmetic(op: char, a: Self, b: Self) -> Result<Self, String> {
        Ok(match (a, b) {
            (Self::Null, _) | (_, Self::Null) => Self::Null,
            (Self::Text(mut a), Self::Text(b)) if op == '+' => {
                if a.len().saturating_add(b.len()) > 16 * 1024 * 1024 {
                    return Err(invalid());
                }
                a.push_str(&b);
                Self::Text(a)
            }
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(match op {
                '+' => a.wrapping_add(b),
                '-' => a.wrapping_sub(b),
                '*' => a.wrapping_mul(b),
                '/' => a.checked_div(b).ok_or_else(invalid)?,
                _ => return Err(invalid()),
            }),
            (a, b) => {
                let a = a.number()?;
                let b = b.number()?;
                Self::Decimal(a.arithmetic(op, b).ok_or_else(invalid)?)
            }
        })
    }

    fn into_result(self, method: &str) -> Result<ResultValue, String> {
        use ResultValue as V;
        if matches!(self, Self::Null) {
            return Ok(V::Null);
        }
        if let Self::Boolean(value) = self {
            return match method {
                "getObject" => Ok(V::BoxedBool(value)),
                "_getInt" | "_getString" | "_getDate" | "_getLongDouble" | "_getObject" => {
                    Ok(V::UndefinedElement)
                }
                _ => Err(conversion("Boolean")),
            };
        }
        if method.starts_with('_') {
            return Ok(match (method, self) {
                ("_getInt", Self::Integer(n)) => V::IntArray(vec![n]),
                ("_getString", Self::Text(t)) => V::StringArray(vec![t]),
                ("_getLongDouble", Self::Decimal(d)) => V::DecimalArray(vec![d.to_native()]),
                _ => V::Null,
            });
        }
        Ok(match method {
            "getInt" => V::Number(match self {
                Self::Integer(n) => n as u32,
                Self::Text(t) => integer(&t),
                Self::Decimal(d) => crate::ks::sql_values::long_double_integer(&d.to_native()),
                _ => return Err(conversion("Number")),
            } as f64),
            "getString" => V::String(match self {
                Self::Integer(n) => n.to_string(),
                Self::Text(t) => t,
                Self::Decimal(d) => d.ks_text(),
                _ => return Err(conversion("String")),
            }),
            "getLongDouble" => V::Decimal(match self {
                Self::Text(t) => decimal(&t)?,
                n => n.number()?.to_native(),
            }),
            "getObject" => match self {
                Self::Decimal(d) => V::Decimal(d.to_native()),
                Self::Text(t) => V::String(t),
                _ => return Err(conversion("Object")),
            },
            "getDate" => return Err(conversion("Date")),
            _ => return Err(conversion("Object")),
        })
    }
}

impl Expression {
    pub(crate) fn fields(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|op| match op {
            Op::Field(name) => Some(name.as_str()),
            _ => None,
        })
    }

    pub(crate) fn get(
        &self,
        method: &str,
        oid: u32,
        scope: u32,
        db: Option<&dyn DatabaseHost>,
    ) -> Result<ResultValue, String> {
        // Expression-only projections do not cause full document reads.
        let input = if self.fields().next().is_some() {
            let db = db.ok_or("SQL expression requires a database")?;
            let rec = db.read(scope, oid)?.ok_or_else(|| api_error(603, ""))?;
            Some((rec, db.shared_schema(scope)?))
        } else {
            None
        };
        let mut stack = Vec::new();
        for op in &self.0 {
            let value = match op {
                Op::Integer(i) => Scalar::Integer(*i),
                Op::Boolean(b) => Scalar::Boolean(*b),
                Op::Logic(op) => {
                    let mut pop_bool = || match stack.pop() {
                        Some(Scalar::Boolean(v)) => Ok(v),
                        _ => Err(conversion("Boolean")),
                    };
                    let right = pop_bool()?;
                    Scalar::Boolean(match op {
                        Logic::Not => !right,
                        Logic::And => pop_bool()? && right,
                        Logic::Or => pop_bool()? || right,
                    })
                }
                // Comparisons are legal projections in the native parser.
                // Its JDBC host reports 668 on a getter, not at prepare or execute.
                Op::Predicate(_) => return Err(conversion("Object")),
                Op::Decimal(d) => Scalar::Decimal(*d),
                Op::Text(s) => Scalar::Text(s.clone()),
                Op::Oid => Scalar::Integer(oid as i32),
                Op::Field(name) => {
                    let (record, schema) = input.as_ref().ok_or_else(invalid)?;
                    let area = schema.areas.get(&record.area).ok_or_else(invalid)?;
                    Self::field(record, area, name)?
                }
                Op::Marker => return Err(api_error(609, "Index out of range")),
                Op::Function(name) => {
                    return Err(api_error(
                        668,
                        &format!("Ошибка выполнения SQL HY000 \nНеизвестная функция: {name}"),
                    ))
                }
                Op::Arithmetic(op) => {
                    let b = stack.pop().ok_or_else(invalid)?;
                    let a = stack.pop().ok_or_else(invalid)?;
                    Scalar::arithmetic(*op, a, b)?
                }
            };
            stack.push(value);
        }
        stack.pop().ok_or_else(invalid)?.into_result(method)
    }

    fn field(
        record: &crate::db::fields::Record,
        area: &Area,
        name: &str,
    ) -> Result<Scalar, String> {
        use crate::db::fields::Value;
        let attr = area
            .fields
            .values()
            .find(|field| field.name == name)
            .ok_or_else(invalid)?
            .id;
        Ok(
            match record
                .fields
                .iter()
                .rev()
                .find(|f| f.id == attr)
                .map(|f| &f.value)
            {
                Some(Value::Integer(v)) => Scalar::Integer(*v as i32),
                Some(Value::String(bytes)) => Scalar::Text(crate::db::decode(bytes)),
                Some(Value::Decimal(bytes)) => Scalar::Decimal(SqlNumber::from_native(bytes)?),
                None => Scalar::Null,
                _ => return Err(conversion("Number")),
            },
        )
    }
}
