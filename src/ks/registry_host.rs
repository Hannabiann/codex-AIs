//! KS registry handles are host objects, not script dictionaries.
use super::*;

#[derive(Debug)]
pub struct Key {
    pub id: Option<u32>,
    pub root: bool,
    pub up_name: String,
}
impl Key {
    pub(super) fn value(id: Option<u32>, root: bool) -> Value {
        Value::RegistryKey(Arc::new(Self { id, root, up_name: String::new() }))
    }
    pub(super) fn opened(id: Option<u32>, path: Option<&str>) -> Value {
        let up_name = path.and_then(|p| p.rsplit_once('\\').map(|(parent, _)| parent)).unwrap_or("").to_owned();
        Value::RegistryKey(Arc::new(Self { id, root: false, up_name }))
    }
    pub(super) fn require_id(&self) -> Result<u32, Fault> {
        self.id.ok_or_else(|| Fault::api(7002, "Invalid registry key"))
    }
}

pub(super) fn string_argument(values: &[Value]) -> Result<Option<String>, Fault> {
    match values.first() {
        Some(Value::String(s)) => Ok(Some(s.to_string())),
        None | Some(Value::Null | Value::Bool(_) | Value::Number(_)) => Ok(None),
        // Native reads an invalid string pointer for some object arguments.
        // Keep a catchable error instead of reproducing memory corruption.
        _ => Err(Fault::api(7002, "Registry name must be a string")),
    }
}

pub(super) fn value(entry: &crate::db::registry::Entry, current: String) -> Value {
    let mut entry = entry.clone();
    // RegWork::QueryValue uses the legacy signed 32-bit atol, then the KS
    // wrapper formats its DWORD with %lu (0072afbe / 007282ec).
    entry.value = if entry.kind == "REG_DWORD" {
        super::super::sql_values::integer(&current).to_string()
    } else { current };
    Value::RegistryValue(Arc::new(entry))
}

pub(super) fn enumeration_index(method: &str, values: &[Value]) -> Result<Option<usize>, Fault> {
    // EnumKey checks the integer tag; both methods pass a native DWORD index.
    // EnumValue's legacy dispatcher reads the low 32-bit payload without a type check.
    let index = match values.first() {
        Some(Value::Number(Number::Integer(n))) => *n as u32,
        _ if method == "EnumKey" => return Err(Fault::api(7002, "EnumKey requires an integer")),
        None | Some(Value::Null) => 0,
        Some(Value::Bool(b)) => u32::from(*b),
        Some(Value::Number(Number::Real(n))) => n.to_bits() as u32,
        // Do not interpret string/object addresses as indexes.
        _ => return Ok(None),
    };
    Ok(Some(index as usize))
}

pub(super) fn member(entry: &crate::db::registry::Entry, name: &str) -> Result<Value, Fault> {
    Ok(match name {
        "NameVal" => Value::String(entry.name.clone().into()),
        "NameType" => Value::integer(match entry.kind.as_str() {
            "REG_SZ" => 1,
            "REG_DWORD" => 4,
            _ => return Err(Fault::api(7002, "Unsupported registry value type")),
        }),
        // REG_DWORD is also returned as a string, as in native QueryValue.
        "Value" => Value::String(entry.value.clone().into()),
        _ => Value::Null,
    })
}

pub(super) fn binary(op: &str, a: &Value, b: &Value) -> Option<Result<Value, Fault>> {
    let host = |v: &Value| matches!(v, Value::RegistryKey(_) | Value::RegistryValue(_));
    if !host(a) && !host(b) { return None; }
    let same = match (a, b) {
        (Value::RegistryKey(a), Value::RegistryKey(b)) => Arc::ptr_eq(a, b),
        (Value::RegistryValue(a), Value::RegistryValue(b)) => Arc::ptr_eq(a, b),
        _ => false,
    };
    Some(match op {
        "===" | "!==" => Ok(Value::Bool(if op == "!==" { !same } else { same })),
        "==" | "!=" if same || matches!(a, Value::Null) || matches!(b, Value::Null) =>
            Ok(Value::Bool(if matches!(op, "!=" | "!==") { !same } else { same })),
        "," | "&&" | "||" => return None,
        "instanceof" => return None,
        _ => Err(Fault::api(7002, "Registry object is not a scalar")),
    })
}
