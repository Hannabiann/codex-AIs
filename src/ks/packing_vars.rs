//! A packet made from a string owns its fields. A packet made from a KS
//! object enumerates and encodes a snapshot, but existing properties still
//! resolve on the source object. New packet-only fields are independent.
use super::{Fault, Object, Runtime, Value};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
// PackingVars is a KS packet format. HTTP percent encoding is a separate
// outer layer applied by the caller.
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
            match chars.next()? {
                '\\' => '\\',
                '1' => '=',
                '2' => '&',
                _ => return None,
            }
        } else {
            c
        });
    }
    Some(out)
}
fn serializable(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
        || matches!(value, Value::Scalar(s) if matches!(**s, super::boxed_scalar::Scalar::NotANumber))
}
const OWNER: &str = "\0pack_owner";
pub(super) fn target(base: &Value, key: &str) -> Result<Option<Object>, Fault> {
    let Value::Object(o) = base else {
        return Ok(None);
    };
    let Some(Value::Object(owner)) = o.borrow().get(OWNER).cloned() else {
        return Ok(None);
    };
    if key.starts_with('\0') || key == "toString" {
        return Ok(None);
    }
    super::shared_graph::refresh(&owner)?;
    let linked = owner.borrow().contains_key(key);
    Ok(linked.then_some(owner))
}
impl Runtime<'_> {
    pub(super) fn packing_vars(&mut self, values: &[Value]) -> Result<Value, Fault> {
        let value = values
            .first()
            .ok_or_else(|| Fault::api(7020, "Bad number of arguments"))?;
        let mut fields: HashMap<String, Value> = HashMap::new();
        match value {
            Value::String(s) => {
                fields.insert("\0typename".into(), Value::String("PackingVars".into()));
                for pair in s.borrow().split('&') {
                    let Some((key, value)) = pair.split_once('=') else {
                        break;
                    };
                    let Some(key) = unpack(key) else {
                        break;
                    };
                    let Some(value) = unpack(value.split('=').next().unwrap_or_default()) else {
                        break;
                    };
                    if key.starts_with('\0') || key == "toString" {
                        continue;
                    }
                    if let Some(previous) = fields.get_mut(&key) {
                        *previous = Value::String(format!("{};{value}", previous.text()).into());
                    } else {
                        fields.insert(key, Value::String(value.into()));
                    }
                }
            }
            Value::Object(o) | Value::ReadOnlyObject(o) => {
                let keys = self.enumeration_keys(value.clone())?;
                for key in keys {
                    let key = key.text();
                    if !key.starts_with('\0') && key != "toString" {
                        let field = self.member(value.clone(), key.clone())?;
                        fields.insert(key, field);
                    }
                }
                if matches!(value, Value::Object(_)) {
                    fields.insert(OWNER.into(), Value::Object(o.clone()));
                }
            }
            _ => return Err(Fault::api(7002, "Type mismatch")),
        }
        fields.insert("\0packing".into(), Value::Bool(true));
        let packet = Rc::new(RefCell::new(fields));
        self.track_document_properties(&packet);
        Ok(Value::Object(packet))
    }
}
pub(super) fn serialize(fields: &HashMap<String, Value>) -> Result<String, Fault> {
    let mut keys = fields
        .keys()
        .filter(|k| !k.starts_with('\0') && k.as_str() != "toString")
        .collect::<Vec<_>>();
    keys.sort();
    let mut text = String::new();
    for key in keys {
        let value = &fields[key];
        if !serializable(value) {
            continue;
        }
        text.push_str(&pack(key));
        text.push('=');
        text.push_str(&pack(&value.text()));
        text.push('&');
    }
    Ok(text)
}
