//! Scripting.Dictionary's in-process Automation value container. SAFEARRAY
//! arguments cross the same marshaling boundary as XML host arguments.
use super::*;
use indexmap::IndexMap;
#[derive(Default)]
pub(in crate::ks::runtime) struct Dictionary {
    // Keep original keys and insertion order for Keys/Items. CompareMode
    // cannot change while the dictionary contains entries.
    entries: IndexMap<Key, (ole_array::Variant, ole_array::Variant)>,
    compare: i32,
}
pub(super) fn is_object(o: &Handle) -> bool {
    matches!(&*o.borrow(), XmlObject::Dictionary(_))
}
#[derive(Hash, Eq, PartialEq)]
enum Key {
    Text(String),
    Integer(i64),
    Empty,
    Date(u64),
}
fn key(v: &ole_array::Variant, case: i32) -> Result<Key, Fault> {
    use ole_array::Variant as V;
    Ok(match v {
        V::String(s) => Key::Text(if case == 1 {
            s.to_lowercase()
        } else {
            s.clone()
        }),
        V::Integer(n) => Key::Integer(*n),
        V::Bool(b) => Key::Integer(if *b { -1 } else { 0 }),
        V::Empty => Key::Empty,
        V::Date(d) => Key::Date(d.millis.to_bits()),
        _ => return Err(Fault::api(7075, "Invalid dictionary key")),
    })
}
pub(super) fn member(o: &Handle, k: &str) -> Result<Value, Fault> {
    let b = o.borrow();
    let XmlObject::Dictionary(d) = &*b else {
        unreachable!()
    };
    match k.to_ascii_lowercase().as_str() {
        "count" => Ok(Value::integer(d.entries.len() as i64)),
        "comparemode" => Ok(Value::integer(d.compare as i64)),
        "add" | "item" | "exists" | "keys" | "items" | "remove" | "removeall" => {
            Ok(Value::XmlMethod(o.clone(), k.into()))
        }
        _ => Err(Fault::api(7010, "Unknown Dictionary member")),
    }
}
pub(super) fn set(o: &Handle, k: &str, v: Value) -> Result<(), Fault> {
    let value = boxed_scalar::host_integer(&v)?;
    let mut b = o.borrow_mut();
    let XmlObject::Dictionary(d) = &mut *b else {
        unreachable!()
    };
    if !k.eq_ignore_ascii_case("CompareMode") {
        return Err(Fault::api(7010, "Unknown Dictionary property"));
    }
    if !d.entries.is_empty() || !(0..=2).contains(&value) {
        return Err(Fault::api(7075, "Invalid Dictionary CompareMode"));
    }
    d.compare = value as i32;
    Ok(())
}
pub(super) fn call(o: Handle, method: &str, values: &[Value]) -> Result<Value, Fault> {
    // Coerce before locking: arguments can refer to this object or retain XML
    // nodes whose locks must never be nested inside the dictionary lock.
    let mut values = values
        .iter()
        .map(ole_array::marshal)
        .collect::<Result<Vec<_>, _>>()?;
    let mut b = o.borrow_mut();
    let XmlObject::Dictionary(d) = &mut *b else {
        unreachable!()
    };
    match (method.to_ascii_lowercase().as_str(), values.len()) {
        ("add", 2) => {
            let v = values.pop().unwrap();
            let k = values.pop().unwrap();
            let id = key(&k, d.compare)?;
            let indexmap::map::Entry::Vacant(slot) = d.entries.entry(id) else {
                return Err(Fault::api(7075, "Dictionary key already exists"));
            };
            slot.insert((k, v));
            Ok(Value::Null)
        }
        ("exists", 1) => Ok(Value::Bool(
            d.entries.contains_key(&key(&values[0], d.compare)?),
        )),
        ("remove", 1) => {
            let id = key(&values[0], d.compare)?;
            let removed = d.entries.shift_remove(&id);
            drop(b);
            removed
                .map(|_| Value::Null)
                .ok_or_else(|| Fault::api(7075, "Dictionary key absent"))
        }
        ("item", 1) => {
            let k = values.pop().unwrap();
            let id = key(&k, d.compare)?;
            let value = d
                .entries
                .entry(id)
                .or_insert((k, ole_array::Variant::Empty))
                .1
                .clone();
            drop(b);
            Ok(value.value())
        }
        ("removeall", 0) => {
            let old = std::mem::take(&mut d.entries);
            drop(b);
            drop(old);
            Ok(Value::Null)
        }
        (op @ ("keys" | "items"), 0) => {
            let items = d
                .entries
                .values()
                .map(|(k, v)| if op == "keys" { k.clone() } else { v.clone() })
                .collect();
            drop(b);
            Ok(ole_array::variants(items))
        }
        _ => Err(Fault::api(7075, "Invalid Dictionary arguments")),
    }
}
