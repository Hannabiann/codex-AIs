//! KS OLEarray values. Elements remain KS variants until the Automation
//! boundary; assigning an integer does not narrow it to a byte in the array.
//! The ordinary shared-object arena preserves aliases across KS executors.
use super::*;
use std::collections::HashSet;

const TYPE: &str = "\0ole_vartype";
const DIMENSIONS: &str = "\0ole_dimensions";
const LOWER: &str = "\0ole_lower";

fn object(length: usize, dimensions: usize, vartype: i64) -> Object {
    Rc::new(RefCell::new(HashMap::from([
        ("length".into(), Value::integer(length as i64)),
        (TYPE.into(), Value::integer(vartype)),
        (DIMENSIONS.into(), Value::integer(dimensions as i64)),
        (LOWER.into(), Value::integer(0)),
    ])))
}
pub(super) fn from_bytes(bytes: Vec<u8>) -> Value {
    let array = object(bytes.len(), 1, 17);
    array.borrow_mut().extend(
        bytes
            .into_iter()
            .enumerate()
            .map(|(i, b)| (i.to_string(), Value::integer(b as i64))),
    );
    Value::OleArray(array)
}
fn integer(value: &Value) -> Result<i64, Fault> {
    boxed_scalar::host_integer(value)
}
pub(super) fn construct(args: &[Value]) -> Result<Value, Fault> {
    let dimensions = integer(
        args.first()
            .ok_or_else(|| Fault::api(7020, "OLEarray dimensions missing"))?,
    )?;
    // Native zero-dimensional construction can hang. Reject invalid shapes
    // instead of recursing indefinitely or allocating from unchecked bounds.
    if !(1..=64).contains(&dimensions) {
        return Err(Fault::api(7001, "Invalid OLEarray dimensions"));
    }
    let count = dimensions as usize * 2 + 1;
    if args.len() < count {
        return Err(Fault::api(7020, "OLEarray bounds missing"));
    }
    let vartype = args.get(count).map(integer).transpose()?.unwrap_or(12);
    let mut lengths = Vec::new();
    let mut total = 1usize;
    let mut children = 0usize;
    for [low, high] in args[1..count].as_chunks::<2>().0 {
        let low = integer(low)?;
        let high = integer(high)?;
        let length =
            high.checked_sub(low)
                .and_then(|n| n.checked_add(1))
                .filter(|&n| n > 0 && n <= u32::MAX as i64)
                .ok_or_else(|| Fault::api(7001, "Invalid OLEarray bounds"))? as usize;
        total = total
            .checked_mul(length)
            .ok_or_else(|| Fault::api(7001, "OLEarray size overflow"))?;
        lengths.push((length, low));
        if lengths.len() < dimensions as usize {
            // Each prefix creates distinct mutable array objects, even if
            // every remaining dimension has length one.
            children = children.saturating_add(total);
        }
    }
    // One-dimensional arrays are sparse. Nested dimensions require a distinct
    // mutable child per element and therefore a bounded allocation.
    if dimensions > 1 && total.max(children) > 1_000_000 {
        return Err(Fault::api(7001, "OLEarray dimensions too large"));
    }
    fn make(lengths: &[(usize, i64)], vartype: i64) -> Result<Value, Fault> {
        let array = object(lengths[0].0, lengths.len(), vartype);
        array
            .borrow_mut()
            .insert(LOWER.into(), Value::integer(lengths[0].1));
        if lengths.len() > 1 {
            for i in 0..lengths[0].0 {
                crate::execution::check()?;
                array
                    .borrow_mut()
                    .insert(i.to_string(), make(&lengths[1..], vartype)?);
            }
        }
        Ok(Value::OleArray(array))
    }
    make(&lengths, vartype)
}
pub(super) fn member(array: &Object, key: &str) -> Value {
    if key.parse::<u32>().is_ok() {
        array.borrow().get(key).cloned().unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}
pub(super) fn set(array: &Object, key: &str, value: Value) {
    if let Ok(index) = key.parse::<u32>() {
        let mut map = array.borrow_mut();
        let length = map["length"].number().unwrap() as u64;
        map.insert(key.into(), value);
        if index as u64 >= length {
            map.insert("length".into(), Value::integer(index as i64 + 1));
        }
    }
}
pub(super) fn delete(array: &Object, key: &str) {
    let Ok(index) = key.parse::<u32>() else {
        return;
    };
    let mut map = array.borrow_mut();
    let length = map["length"].number().unwrap() as u64;
    if index as u64 >= length {
        return;
    }
    let shifted = map
        .iter()
        .filter_map(|(k, v)| {
            k.parse::<u32>()
                .ok()
                .filter(|&i| i > index)
                .map(|i| ((i - 1).to_string(), v.clone()))
        })
        .collect::<Vec<_>>();
    map.retain(|k, _| k.parse::<u32>().map_or(true, |i| i < index));
    map.extend(shifted);
    map.insert("length".into(), Value::integer(length as i64 - 1));
}
pub(super) fn call(array: &Object, method: &str, args: &[Value]) -> Result<Value, Fault> {
    if matches!(method, "dim" | "toString") {
        return Ok(Value::Null);
    }
    if !matches!(method, "getItem" | "setItem") {
        return Err(Fault::api(7010, "Unknown OLEarray method"));
    }
    if args.len() < if method == "setItem" { 2 } else { 1 } {
        return Err(Fault::api(7020, "OLEarray argument missing"));
    }
    let index = integer(&args[0])?;
    shared_graph::refresh(array)?;
    if method == "getItem" {
        return Ok(member(array, &index.to_string()));
    }
    if index < 0 || index as f64 >= array.borrow()["length"].number()? {
        return Err(Fault::api(609, "OLEarray index out of bounds"));
    }
    let mutation = shared_graph::Mutation::begin(Some(array), Some(&index.to_string()))?;
    set(array, &index.to_string(), args[1].clone());
    mutation.finish(Ok(Value::Null))
}
pub(super) fn bytes(array: &Object) -> Result<Vec<u8>, Fault> {
    byte_dimension(array, &mut HashSet::new())
}
fn byte_dimension(array: &Object, seen: &mut HashSet<usize>) -> Result<Vec<u8>, Fault> {
    shared_graph::refresh(array)?;
    let (kind, dimensions, length) = {
        let map = array.borrow();
        (
            map[TYPE].number()? as i64,
            map[DIMENSIONS].number()? as usize,
            map["length"].number()? as usize,
        )
    };
    if kind != 17 {
        marshal_array(array, seen)?;
        return Err(Fault::api(7075, "Automation byte array required"));
    }
    let identity = Rc::as_ptr(array) as usize;
    if seen.len() >= 64 || !seen.insert(identity) {
        return Err(Fault::api(
            7001,
            "Cyclic or too deeply nested Automation array",
        ));
    }
    if length == 0 {
        return Err(Fault::api(7075, "Empty Automation byte array"));
    }
    // MSXML reads the first entry along each outer index, even for a
    // multidimensional SAFEARRAY. Validate/marshal every entry first.
    // Keep UI1 as bytes: a large RTF must not allocate a full VARIANT per byte.
    let mut bytes = Vec::new();
    bytes
        .try_reserve(length.min(array.borrow().len()))
        .map_err(|_| Fault::api(7001, "Automation byte array allocation failed"))?;
    for i in 0..length {
        if i % 1024 == 0 {
            crate::execution::check()?;
        }
        let value = array
            .borrow()
            .get(&i.to_string())
            .cloned()
            .unwrap_or(Value::Null);
        let byte = if dimensions > 1 {
            let Value::OleArray(child) = value else {
                return Err(Fault::api(7001, "OLEarray dimension expected"));
            };
            byte_dimension(&child, seen)?[0]
        } else {
            integer(&value)? as u8
        };
        bytes.push(byte);
    }
    seen.remove(&identity);
    Ok(bytes)
}
// Owned Automation values contain no interpreter Rc/RefCell handles. They
// can be retained by a host object and retrieved by another KS executor.
#[derive(Clone, Debug)]
pub(super) enum Variant {
    Empty,
    Integer(i64),
    Real(f64),
    Bool(bool),
    String(String),
    Date(crate::ks::date::Date),
    Object(xml_ole::Handle),
    Array(Arc<AutomationArray>),
}
#[derive(Clone, Debug)]
pub(super) struct AutomationArray {
    vartype: i64,
    dimensions: usize,
    lower: i64,
    // Absent VT_VARIANT entries read back as Empty. Preserve sparse bounds
    // without materializing every hole up to the largest assigned index.
    sparse: Option<(usize, Vec<usize>)>,
    values: Vec<Variant>,
}
pub(super) fn variants(values: Vec<Variant>) -> Value {
    Variant::Array(Arc::new(AutomationArray {
        vartype: 12,
        dimensions: 1,
        lower: 0,
        sparse: None,
        values,
    }))
    .value()
}
impl Variant {
    pub(super) fn value(&self) -> Value {
        match self {
            Self::Empty => Value::Null,
            Self::Integer(n) => Value::integer(*n),
            Self::Real(n) => Value::real(*n),
            Self::Bool(b) => Value::Bool(*b),
            Self::String(s) => Value::String(s.clone().into()),
            Self::Date(d) => Value::Date(d.handle()),
            Self::Object(o) => Value::Xml(o.clone()),
            Self::Array(a) => {
                let length = a.sparse.as_ref().map_or(a.values.len(), |(n, _)| *n);
                let obj = object(length, a.dimensions, a.vartype);
                obj.borrow_mut()
                    .insert(LOWER.into(), Value::integer(a.lower));
                for (i, v) in a.values.iter().enumerate() {
                    let index = a.sparse.as_ref().map_or(i, |(_, indices)| indices[i]);
                    obj.borrow_mut().insert(index.to_string(), v.value());
                }
                Value::OleArray(obj)
            }
        }
    }
}
pub(super) fn marshal(value: &Value) -> Result<Variant, Fault> {
    marshal_value(value, &mut HashSet::new())
}
fn marshal_value(value: &Value, seen: &mut HashSet<usize>) -> Result<Variant, Fault> {
    Ok(match value {
        Value::Number(Number::Integer(n)) => Variant::Integer(*n),
        Value::Bool(b) => Variant::Bool(*b),
        Value::String(s) => Variant::String(s.borrow().clone()),
        Value::Date(d) => Variant::Date(d.borrow()),
        Value::Xml(o) => Variant::Object(o.clone()),
        Value::OleArray(a) => Variant::Array(Arc::new(marshal_array(a, seen)?)),
        // The native KS bridge exports real literals and ordinary KS objects
        // as VT_EMPTY, rather than inventing a COM dispatch object for them.
        _ => Variant::Empty,
    })
}
fn marshal_array(array: &Object, seen: &mut HashSet<usize>) -> Result<AutomationArray, Fault> {
    crate::execution::check()?;
    let identity = Rc::as_ptr(array) as usize;
    if seen.len() >= 64 || !seen.insert(identity) {
        return Err(Fault::api(
            7001,
            "Cyclic or too deeply nested Automation array",
        ));
    }
    shared_graph::refresh(array)?;
    let (vartype, dimensions, lower, length) = {
        let map = array.borrow();
        let vartype = map[TYPE].number()? as i64;
        if !matches!(vartype,2..=14|16..=23) {
            return Err(Fault::api(652, "Invalid Automation array type"));
        }
        let length = map["length"].number()? as usize;
        (
            vartype,
            map[DIMENSIONS].number()? as usize,
            map.get(LOWER).map(integer).transpose()?.unwrap_or(0),
            length,
        )
    };
    let sparse = if dimensions == 1 && vartype == 12 && array.borrow().len() < length {
        let mut indices = array
            .borrow()
            .keys()
            .filter_map(|k| {
                let i = k.parse::<u32>().ok()? as usize;
                (i < length && k == &i.to_string()).then_some(i)
            })
            .collect::<Vec<_>>();
        indices.sort_unstable();
        Some((length, indices))
    } else {
        None
    };
    let count = sparse.as_ref().map_or(length, |(_, indices)| indices.len());
    let mut result = Vec::new();
    result
        .try_reserve(count.min(array.borrow().len()))
        .map_err(|_| Fault::api(7001, "Automation array allocation failed"))?;
    for pos in 0..count {
        crate::execution::check()?;
        let i = sparse.as_ref().map_or(pos, |(_, indices)| indices[pos]);
        let value = array
            .borrow()
            .get(&i.to_string())
            .cloned()
            .unwrap_or(Value::Null);
        let v = if dimensions > 1 {
            let Value::OleArray(a) = &value else {
                return Err(Fault::api(7001, "OLEarray dimension expected"));
            };
            Variant::Array(Arc::new(marshal_array(a, seen)?))
        } else {
            match vartype {
                2 | 3 | 16..=19 | 22 | 23 => {
                    let n = integer(&value)?;
                    Variant::Integer(match vartype {
                        2 => n as i16 as i64,
                        16 => n as i8 as i64,
                        17 => n as u8 as i64,
                        18 => n as u16 as i64,
                        19 | 23 => n as u32 as i64,
                        _ => n as i32 as i64,
                    })
                }
                4 | 5
                    if matches!(value, Value::Number(_) | Value::Date(_) | Value::Scalar(_))
                        && !matches!(&value,Value::Scalar(s) if matches!(&**s,boxed_scalar::Scalar::Boolean(_))) =>
                {
                    Variant::Real(0.0)
                }
                11 if matches!(value, Value::Bool(_) | Value::Scalar(_)) => Variant::Bool(false),
                12 => marshal_value(&value, seen)?,
                _ => return Err(Fault::api(7002, "Automation array element type mismatch")),
            }
        };
        result.push(v);
    }
    seen.remove(&identity);
    Ok(AutomationArray {
        vartype,
        dimensions,
        lower,
        sparse,
        values: result,
    })
}
pub(super) fn text(bytes: &[u8]) -> Result<String, Fault> {
    // Automation converts UI1 SAFEARRAY to a UTF-16 BSTR. A final odd byte
    // is zero-extended; native node setters stop at the first NUL unit.
    let units = bytes
        .chunks(2)
        .map(|b| u16::from_le_bytes([b[0], *b.get(1).unwrap_or(&0)]))
        .take_while(|&n| n != 0)
        .collect::<Vec<_>>();
    String::from_utf16(&units).map_err(|_| Fault::api(7075, "Invalid UTF-16 Automation string"))
}
pub(super) fn binary(op: &str, a: &Value, b: &Value) -> Option<Result<Value, Fault>> {
    if !matches!(a, Value::OleArray(_)) && !matches!(b, Value::OleArray(_)) {
        return None;
    }
    Some(match op {
        "instanceof" if class::name(b).as_deref() == Some("OLEarray") => Ok(Value::Bool(false)),
        "===" | "!==" => Ok(Value::Bool(equal(a, b) == (op == "==="))),
        "==" | "!=" if equal(a, b) || matches!(a, Value::Null) || matches!(b, Value::Null) => {
            Ok(Value::Bool(equal(a, b) == (op == "==")))
        }
        _ => Err(Fault::api(7002, "OLEarray operand type mismatch")),
    })
}
