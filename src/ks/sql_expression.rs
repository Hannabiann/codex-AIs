//! Scalar expressions used in the SELECT list. The host evaluates them
//! when a getter reads a row. A missing marker in a predicate is different:
//! the cursor cannot even be opened until its value has been supplied.
use super::{Issue, Parser, Token};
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
    Function,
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
    IsNull(bool),
    Like(bool),
    Between(bool),
    In(usize, bool),
}

impl PredicateOp {
    fn label(&self) -> &'static str {
        use super::Comparison::*;
        match self {
            Self::Compare(op) => match op {
                Eq => "=",
                Ne => "!=",
                Lt => "<",
                Le => "<=",
                Gt => ">",
                Ge => ">=",
            },
            Self::IsNull(false) => "ISNULL",
            Self::IsNull(true) => "ISNOTNULL",
            Self::Like(false) => "Like",
            Self::Like(true) => "Not Like",
            Self::Between(false) => "Between",
            Self::Between(true) => "Not Between",
            Self::In(_, false) => "IN",
            Self::In(_, true) => "NOT IN",
        }
    }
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

impl Parser<'_> {

    // WHERE uses the same precedence, overflow and division rules as the
    // SELECT list. Only expressions independent of the row can supply an
    // index key. Keep references until the schema has been checked.
    pub(super) fn where_operand(&mut self, area: &str) -> Result<super::Operand, String> {
        use super::Operand;
        let start = self.at;
        let mut code = Vec::new();
        let mut qualifiers = Vec::new();
        self.calc(&mut qualifiers, &mut code, 0, 0)?;
        for q in qualifiers {
            if !self.matches_area(&self.tokens[q].1, area) {
                return Err(api_error(102, ""));
            }
        }
        let mut real = self.tokens[start..self.at].iter().filter(|t| !matches!(t.0,'('|')'));
        if let Some(t) = real.next() {
            if real.next().is_none() && t.0 != '?' && !matches!(code.as_slice(), [Op::Function]) {
                return self.operand_token(t);
            }
        }
        let mut values = Vec::new();
        let mut fields = Vec::new();
        let mut invalid_op = None;
        let mut function = false;
        for instruction in code {
            match instruction {
                Op::Integer(n) => values.push(Some(Scalar::Integer(n))),
                Op::Decimal(n) => values.push(Some(Scalar::Decimal(n))),
                Op::Text(t) => values.push(Some(Scalar::Text(t))),
                Op::Field(name) => {
                    if !matches!(name.as_str(), "KODEKS_NAME" | "OBJECT" | "FREETEXT_RANK") {
                        fields.push(name);
                    }
                    values.push(None);
                }
                Op::Oid => {
                    fields.push("OID".to_string());
                    values.push(None);
                }
                Op::Function => function = true,
                Op::Arithmetic(op) if !function && invalid_op.is_none() => {
                    let b = values.pop().ok_or_else(syntax)?;
                    let a = values.pop().ok_or_else(syntax)?;
                    let constant = match (a,b) {
                        (Some(Scalar::Text(a)),Some(Scalar::Text(b))) if op == '+' => {
                            Some(Scalar::arithmetic(op,Scalar::Text(a),Scalar::Text(b))?)
                        }
                        (Some(a @ (Scalar::Integer(_) | Scalar::Decimal(_))),
                         Some(b @ (Scalar::Integer(_) | Scalar::Decimal(_)))) => {
                            Some(Scalar::arithmetic(op, a, b)?)
                        }
                        _ => {
                            invalid_op = Some(match op {
                                '+' => "+",
                                '-' => "-",
                                '*' => "*",
                                '/' => "/",
                                _ => return Err(syntax()),
                            });
                            None
                        }
                    };
                    values.push(constant);
                }
                Op::Arithmetic(_) => (),
                Op::Marker | Op::Logic(_) | Op::Predicate(_) | Op::Boolean(_) => return Err(syntax()),
            }
        }
        if function {
            return Ok(Operand::Function(fields));
        }
        if let Some(op) = invalid_op {
            return Ok(Operand::Invalid(op,fields));
        }
        if !fields.is_empty() {
            return Ok(Operand::Field(fields.pop().ok_or_else(syntax)?,false));
        }
        let (kind, text, folded) = match values.pop().flatten().ok_or_else(syntax)? {
            Scalar::Integer(n) => ('n', n.to_string(), None),
            Scalar::Decimal(n) => ('n', n.ks_text(), Some(n)),
            Scalar::Text(s) => ('\'', s, None),
            _ => return Err(syntax()),
        };
        // The original driver marks folded values at the empty start span.
        Ok(Operand::Literal(Token::at(kind, text, 0, 0), folded))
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
        qualifiers: &mut Vec<usize>,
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
        q: &mut Vec<usize>,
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
        q: &mut Vec<usize>,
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
                let invert = self.kw("NOT");
                if !self.kw("NULL") {
                    return Err(syntax());
                }
                out.push(Op::Predicate(PredicateOp::IsNull(invert)));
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
                    out.push(Op::Predicate(PredicateOp::In(count, invert)));
                } else if self.kw("BETWEEN") {
                    self.calc(q, out, 0, depth)?;
                    if !self.kw("AND") {
                        return Err(syntax());
                    }
                    self.calc(q, out, 0, depth)?;
                    out.push(Op::Predicate(PredicateOp::Between(invert)));
                } else if self.kw("LIKE") {
                    self.calc(q, out, 0, depth)?;
                    out.push(Op::Predicate(PredicateOp::Like(invert)));
                } else if invert {
                    return Err(syntax());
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
        qualifiers: &mut Vec<usize>,
        out: &mut Vec<Op>,
        min_precedence: u8,
        depth: usize,
    ) -> Result<(), String> {
        if self.depth + depth > 32 {
            return Err("SQL nesting limit".into());
        }
        let start = self.at;
        let Token(kind, mut text, _) = self
            .tokens
            .get(start)
            .ok_or_else(|| self.operand_expected(start))?
            .clone();
        self.at += 1;
        match kind {
            '?' => out.push(Op::Marker),
            '\'' => out.push(Op::Text(text)),
            'n' => {
                // Only the canonical spelling of a signed 32-bit integer
                // is an integer constant. E.g. 01, 1. and 1E0 are decimals.
                if text == "-" {
                    // A minus before a dot leaves the dot in the input.
                    return Err(self.syntax_at(self.at, Issue::InvalidList));
                }
                let integer = text.parse::<i32>().ok().filter(|_| {
                    let digits = text.strip_prefix('-').unwrap_or(&text);
                    digits.len() == 1 || !digits.starts_with('0')
                });
                out.push(if let Some(n) = integer {
                    Op::Integer(n)
                } else {
                    Op::Decimal(SqlNumber::parse(&text).map_err(|_| syntax())?)
                });
            }
            '(' => {
                self.logical(qualifiers, out, depth + 1)?;
                if !self.sym(')') {
                    return Err(self.syntax_at(start, Issue::CloseParen));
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
                return Err(self.operand_expected(start))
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
                out.push(Op::Function);
            }
            'w' | '"' => {
                let mut quoted = kind == '"';
                if self.sym('.') {
                    qualifiers.push(self.at - 2);
                    quoted = self.tokens.get(self.at).is_some_and(|t| t.0 == '"');
                    text = self.projection_field()?;
                }
                out.push(if !quoted && text == "OID" {
                    Op::Oid
                } else {
                    Op::Field(text)
                });
            }
            _ => return Err(self.operand_expected(start)),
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
    // A repeated field adds a count after its values on the SQL stack.
    // A single unsupported type (e.g. a date) adds just one operand.
    List,
    NonNumeric,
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
            // With a list on the right, the top two operands are its
            // count and last item. An earlier NULL is not reached.
            (_, Self::List) => return Err(Issue::arithmetic_type_error(op)),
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
            (a @ (Self::Integer(_) | Self::Decimal(_)),
             b @ (Self::Integer(_) | Self::Decimal(_))) => {
                let a = a.number()?;
                let b = b.number()?;
                Self::Decimal(a.arithmetic(op, b).ok_or_else(|| {
                    if crate::settings::kodweb_sql() || (op == '/' && b.is_zero()) {
                        api_error(102, "")
                    } else {
                        invalid()
                    }
                })?)
            }
            _ => return Err(Issue::arithmetic_type_error(op)),
        })
    }

    fn into_result(self, method: &str) -> Result<ResultValue, String> {
        use ResultValue as V;
        if matches!(self, Self::Null) {
            return Ok(match method {
                "getStream" | "getAsciiStream" => V::EmptyStream,
                _ => V::Null,
            });
        }
        if method.starts_with('_') {
            return Ok(match (method, self) {
                (_, Self::Boolean(_)) => V::UndefinedElement,
                ("_getInt", Self::Integer(n)) => V::IntArray(vec![n]),
                ("_getString", Self::Text(t)) => V::StringArray(vec![t]),
                ("_getLongDouble", Self::Decimal(d)) => V::NumericExpression(d, true),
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
            "getLongDouble" => match self {
                Self::Text(t) => V::NumericExpression(decimal(&t)?, false),
                Self::Boolean(_) => return Err(conversion("Long double")),
                n => V::NumericExpression(n.number()?, false),
            },
            "getObject" => match self {
                Self::Boolean(b) => V::BoxedBool(b),
                Self::Decimal(d) => V::NumericExpression(d, false),
                Self::Text(t) => V::String(t),
                _ => return Err(conversion("Object")),
            },
            "getDate" => return Err(conversion("Date")),
            "getAsciiStream" | "getStream" => return Err(conversion("Stream")),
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
                Op::Predicate(op) => {
                    return Err(api_error(
                        668,
                        &format!(
                            "Ошибка выполнения SQL HY000 \nОперация не поддерживается: {}",
                            op.label()
                        ),
                    ))
                }
                Op::Decimal(d) => Scalar::Decimal(*d),
                Op::Text(s) => Scalar::Text(s.clone()),
                Op::Oid => Scalar::Integer(oid as i32),
                Op::Field(name) => {
                    let (record, schema) = input.as_ref().ok_or_else(invalid)?;
                    let area = schema.areas.get(&record.area).ok_or_else(invalid)?;
                    Self::field(record, area, name)?
                }
                Op::Marker => return Err(api_error(609, "Index out of range")),
                Op::Function => {
                    return Err(api_error(
                        668,
                        "Ошибка выполнения SQL HY000 \nНеизвестная функция",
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
        let mut values = record.fields.iter().filter(|f| f.id == attr);
        let Some(first) = values.next() else { return Ok(Scalar::Null) };
        // Scalar getters choose the last entry. Arithmetic instead
        // distinguishes a list from either of its elements.
        if values.next().is_some() {
            return Ok(Scalar::List);
        }
        Ok(match &first.value {
            Value::Integer(v) => Scalar::Integer(*v as i32),
            Value::String(bytes) => Scalar::Text(crate::db::decode(bytes)),
            Value::Decimal(bytes) => Scalar::Decimal(SqlNumber::from_native(bytes)?),
            _ => Scalar::NonNumeric,
        })
    }
}
