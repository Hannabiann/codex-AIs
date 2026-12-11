//! Native navigation parameters: a mutable map with a computed toString property.
use super::{Fault, Value};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
pub(super) fn escape(value: &str) -> Result<String, Fault> {
    let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(value);
    if bad {
        return Err("URL value cannot be encoded as CP1251".into());
    }
    Ok(bytes
        .iter()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"@*_-./".contains(b) {
                (*b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect())
}
// PackingVars is a KS packet format. HTTP percent encoding is a separate
// outer layer (escape above is also used by generated HTML links).
fn pack(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '=' => out.push_str("\\1"),
            '&' => out.push_str("\\2"),
            c => out.push(c),
        }
    }
    out
}
fn unpack(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' {
            match chars.next()? { '\\' => '\\', '1' => '=', '2' => '&', _ => return None }
        } else { c });
    }
    Some(out)
}
fn serializable(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
        || matches!(value, Value::Scalar(s) if matches!(**s, super::boxed_scalar::Scalar::NotANumber))
}
pub(super) fn construct(values: &[Value]) -> Result<Value, Fault> {
    let value = values.first().ok_or_else(|| Fault::api(7020, "Bad number of arguments"))?;
    let mut fields: HashMap<String, Value> = HashMap::new();
    match value {
        Value::String(s) => {
            for pair in s.borrow().split('&') {
                let Some((key, value)) = pair.split_once('=') else { break; };
                let Some(key) = unpack(key) else { break; };
                let Some(value) = unpack(value.split('=').next().unwrap_or_default()) else { break; };
                if key.starts_with('\0') || key == "toString" { continue; }
                if let Some(previous) = fields.get_mut(&key) {
                    *previous = Value::String(format!("{};{value}", previous.text()).into());
                } else {
                    fields.insert(key, Value::String(value.into()));
                }
            }
        }
        Value::Object(o) | Value::ReadOnlyObject(o) => {
            for (key, value) in o.borrow().iter() {
                if !key.starts_with('\0') && key != "toString" && serializable(value) {
                    fields.insert(key.clone(), value.clone());
                }
            }
        }
        _ => return Err(Fault::api(7002, "Type mismatch")),
    }
    fields.insert("\0packing".into(), Value::Bool(true));
    Ok(Value::Object(Rc::new(RefCell::new(fields))))
}
pub(super) fn serialize(fields: &HashMap<String, Value>) -> Result<String, Fault> {
    let mut keys = fields.keys()
        .filter(|k| !k.starts_with('\0') && k.as_str() != "toString")
        .collect::<Vec<_>>();
    keys.sort();
    let mut text = String::new();
    for key in keys {
        let value = &fields[key];
        if !serializable(value) { continue; }
        text.push_str(&pack(key));
        text.push('=');
        text.push_str(&pack(&value.text()));
        text.push('&');
    }
    Ok(text)
}
