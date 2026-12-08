//! Native Number/Boolean objects are distinct from bytecode scalar literals.
//! They retain identity, while numeric binary dispatch uses the other operand's
//! integer/real tag. These are KS contracts, not JavaScript coercions.
use super::*;

#[derive(Debug)]
pub(super) enum Scalar {
    Number(f64),
    Boolean(bool),
    NotANumber,
}
impl Scalar {
    pub(super) fn value(self) -> Value {
        Value::Scalar(Arc::new(self))
    }
    pub(super) fn text(&self) -> String {
        match self {
            Self::Number(n) => native_number_text(*n),
            Self::Boolean(b) => if *b { "True" } else { "False" }.into(),
            Self::NotANumber => "NaN".into(),
        }
    }
    pub(super) fn kind(&self) -> &'static str {
        if matches!(self, Self::Boolean(_)) {
            "Boolean"
        } else {
            "number"
        }
    }
    pub(super) fn truth(&self) -> bool {
        match self {
            Self::Number(n) => *n != 0.0,
            Self::Boolean(b) => *b,
            Self::NotANumber => true,
        }
    }
    pub(super) fn number(&self) -> f64 {
        match self {
            Self::Number(n) => *n,
            Self::Boolean(b) => u8::from(*b) as f64,
            Self::NotANumber => f64::NAN,
        }
    }
    pub(super) fn integer(&self) -> Result<Number, Fault> {
        match self {
            Self::Number(n) => Ok(Number::Integer(truncate(*n))),
            _ => Err(mismatch()),
        }
    }
}
pub(super) fn mismatch() -> Fault {
    Fault::api(7002, "Type mismatch")
}
// Integer positions in native host methods accept boxed Number, but not a
// real literal, Boolean, null, or a numeric string. Do not use Value::number:
// its more permissive conversions belong to different KS operations.
pub(super) fn host_integer(value: &Value) -> Result<i64, Fault> {
    match value {
        Value::Number(Number::Integer(n)) => Ok(*n),
        Value::Scalar(n) if matches!(**n, Scalar::Number(_)) => Ok(truncate(n.number())),
        _ => Err(mismatch()),
    }
}
// Match the signed 64-bit conversion used by the native numeric object.
fn truncate(n: f64) -> i64 {
    if !n.is_finite() || !(-9223372036854775808.0..9223372036854775808.0).contains(&n) {
        i64::MIN
    } else {
        n as i64
    }
}
pub(super) fn construct(name: &str, values: &[Value]) -> Result<Value, Fault> {
    let v = values
        .first()
        .ok_or_else(|| Fault::api(7020, "Bad number of arguments"))?;
    match (name, v) {
        ("Number", Value::Number(n)) => Ok(Scalar::Number(n.as_f64()).value()),
        ("Number", Value::Scalar(n)) if matches!(**n, Scalar::Number(_)) => {
            Ok(Scalar::Number(n.number()).value())
        }
        ("Boolean", Value::Bool(b)) => Ok(Scalar::Boolean(*b).value()),
        ("Boolean", Value::Scalar(b)) if matches!(**b, Scalar::Boolean(_)) => {
            Ok(Scalar::Boolean(b.truth()).value())
        }
        _ => Err(mismatch()),
    }
}
fn number(v: &Value, real: bool) -> Result<Number, Fault> {
    match v {
        Value::Number(n) => Ok(*n),
        Value::Scalar(n) if matches!(**n, Scalar::Number(_)) => {
            if real {
                Ok(Number::Real(n.number()))
            } else {
                n.integer()
            }
        }
        Value::Null => Ok(Number::Integer(0)),
        _ => Err(mismatch()),
    }
}
fn boxed_number(v: &Value) -> bool {
    matches!(v, Value::Scalar(n) if matches!(**n, Scalar::Number(_)))
}
fn boolean(v: &Value) -> bool {
    matches!(v, Value::Bool(_))
        || matches!(v, Value::Scalar(n) if matches!(**n, Scalar::Boolean(_)))
}
fn numeric(v: &Value) -> bool {
    matches!(v, Value::Number(_) | Value::Null) || boxed_number(v)
}
pub(super) fn binary(op: &str, a: &Value, b: &Value) -> Option<Result<Value, Fault>> {
    debug_assert!(matches!(a, Value::Scalar(_)) || matches!(b, Value::Scalar(_)));
    let real =
        matches!(a, Value::Number(Number::Real(_))) || matches!(b, Value::Number(Number::Real(_)));
    if matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") {
        let result = if matches!(op, "==" | "!=")
            && (matches!(a, Value::Null) || matches!(b, Value::Null))
        {
            op == "!="
        } else if matches!(op, "==" | "!=")
            && ((boxed_number(a) && boolean(b)) || (boolean(a) && boxed_number(b)))
        {
            (a.truth() == b.truth()) == (op == "==")
        } else if numeric(a) && numeric(b) {
            let cmp = number(a, real).ok()?.compare(number(b, real).ok()?);
            match op {
                "==" => cmp.is_some_and(|c| c.is_eq()),
                "!=" => !cmp.is_some_and(|c| c.is_eq()),
                "<" => cmp.is_some_and(|c| c.is_lt()),
                ">" => cmp.is_some_and(|c| c.is_gt()),
                "<=" => cmp.is_some_and(|c| !c.is_gt()),
                _ => cmp.is_some_and(|c| !c.is_lt()),
            }
        } else {
            comparison::test(op, &a.text(), &b.text())
        };
        return Some(Ok(Value::Bool(result)));
    }
    if !matches!(
        op,
        "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>"
    ) {
        return None;
    }
    Some((|| {
        if op == "+" && (!numeric(a) || !numeric(b)) {
            let text = a.text() + &b.text();
            if text.len() > 4 * 1024 * 1024 {
                return Err("KS string limit".into());
            }
            return Ok(Value::String(text.into()));
        }
        if matches!(op, "/" | "%") && numeric(b) && number(b, real)?.as_f64() == 0.0 {
            return Err(Fault::api(7013, "Zero divide"));
        }
        if matches!(op, "&" | "|" | "^" | "<<" | ">>" | ">>>")
            && (matches!(a, Value::Null) || matches!(b, Value::Null))
        {
            return Err(mismatch());
        }
        if numeric(a)
            && numeric(b)
            && ((op == "*" && (matches!(a, Value::Null) || matches!(b, Value::Null)))
                || (op == "/" && matches!(a, Value::Null)))
        {
            return Ok(Value::Null);
        }
        number(a, real)?
            .arithmetic(op, number(b, real)?)
            .map(Value::Number)
            .map_err(|e| {
                if e == "Division by zero" {
                    Fault::api(7013, "Zero divide")
                } else {
                    mismatch()
                }
            })
    })())
}
