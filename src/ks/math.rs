//! Math host operations of the KS VM (not JavaScript Math).
use super::{Fault, Number, Value};

// ABI values verified against KS Math. Full-precision Rust constants change
// script comparisons and computed values (including the reciprocal).
#[expect(clippy::approx_constant, reason = "match kodweb's decimal Math constants")]
pub(super) fn property(key: &str) -> Value {
    let value = match key {
        "PI" => 3.14159265359,
        "E" => std::f64::consts::E,
        "LN2" => 0.69314718056,
        "LN10" => 2.30258509299,
        "SQRT2" => 1.41421356237,
        "SQRT1_2" => 1.0 / 1.41421356237,
        _ => return Value::Null,
    };
    Value::real(value)
}

pub(super) fn call(name: &str, args: &[Value]) -> Result<Value, Fault> {
    let name = name.strip_prefix("Math.").unwrap_or(name);
    if matches!(name, "min" | "max" | "pow") {
        if args.len() != 2 { return Err(Fault::api(7020, "Bad number of arguments")); }
        let (Value::Number(a), Value::Number(b)) = (&args[0], &args[1]) else {
            return Ok(Value::Null);
        };
        if name == "pow" { return Ok(Value::real(a.as_f64().powf(b.as_f64()))); }
        if a.is_nan() || b.is_nan() { return Ok(Value::real(f64::NAN)); }
        let n = if (name == "min") == a.compare(*b).is_some_and(|c| c.is_lt()) { *a } else { *b };
        return Ok(Value::Number(if matches!((a,b), (Number::Integer(_), Number::Integer(_))) {
            n
        } else { Number::Real(n.as_f64()) }));
    }
    if !matches!(name, "abs" | "floor" | "ceil" | "round" | "sqrt"
        | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "exp" | "log") {
        return Err(Fault::api(7010, ""));
    }
    // Native unary methods consume their first argument and ignore the rest.
    let arg = args.first().ok_or_else(|| Fault::api(7020, "Bad number of arguments"))?;
    let Value::Number(n) = arg else { return Err(Fault::api(7002, "")); };
    if name == "abs" {
        return Ok(Value::Number(match *n {
            Number::Integer(n) => Number::Integer(n.wrapping_abs()),
            Number::Real(n) => Number::Real(n.abs()),
        }));
    }
    let x = n.as_f64();
    // This bound also applies to atan in the native host API.
    if matches!(name, "asin" | "acos" | "atan") && !(-1.0..=1.0).contains(&x) {
        return Err(Fault::api(7001, "Bad argument ()"));
    }
    Ok(Value::real(match name {
        "sin" => x.sin(), "cos" => x.cos(), "tan" => x.tan(),
        "asin" => x.asin(), "acos" => x.acos(), "atan" => x.atan(),
        "exp" => x.exp(), "log" if x < 0.0 => -1.7e308, "log" => x.ln(),
        "floor" => x.floor(), "ceil" => x.ceil(), "round" => {
            let rounded = (x + 0.5).floor();
            if rounded == 0.0 { rounded.copysign(x) } else { rounded }
        },
        "sqrt" if x < 0.0 => 0.0, "sqrt" => x.sqrt(),
        _ => unreachable!(),
    }))
}
