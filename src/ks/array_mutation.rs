//! Native KS array operations. Bounds differ from JavaScript (notably slice).
use super::{array_index, boxed_scalar::host_integer as index, Fault, Object, Runtime, Value};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

fn bound(n: i64, len: usize) -> usize {
    let n = n as i128;
    (if n < 0 { n + len as i128 } else { n }).clamp(0, len as i128) as usize
}
fn array(mut map: HashMap<String, Value>, len: usize) -> Value {
    map.insert("length".into(), Value::numeric(len as f64));
    Value::Array(Rc::new(RefCell::new(map)))
}

impl Runtime<'_> {
    pub(super) fn array_concat(&mut self, owner: Object, args: &[Value]) -> Result<Value, Fault> {
        let [Value::Array(other)] = args else {
            return Err(Fault::api(7002, "Type mismatch"));
        };
        // The second operand can be another shared object or the receiver.
        // Refresh before borrowing either map. Nested objects remain aliases.
        if !Rc::ptr_eq(&owner, other) {
            super::shared_graph::refresh(other)?;
        }
        let (left, right) = (owner.borrow(), other.borrow());
        let n = left["length"].number()? as usize;
        let m = right["length"].number()? as usize;
        let len = n
            .checked_add(m)
            .filter(|v| *v <= u32::MAX as usize)
            .ok_or("KS concat array limit")?;
        let mut result = HashMap::new();
        result
            .try_reserve(left.len().saturating_add(right.len()))
            .map_err(|e| format!("Array.concat allocation: {e}"))?;
        for (src, offset, count) in [(&*left, 0, n), (&*right, n, m)] {
            for (key, value) in src {
                self.tick()?;
                if let Some(i) = array_index(key, count) {
                    result.insert((offset + i).to_string(), value.clone());
                }
            }
        }
        Ok(array(result, len))
    }

    pub(super) fn array_mutation(
        &mut self,
        owner: Object,
        method: &str,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let map = owner.borrow();
        let len = map["length"].number()? as usize;
        let (start, count, inserted) = match method {
            "slice" | "splice" => {
                let start = bound(
                    index(args.first().ok_or_else(|| Fault::api(7002, ""))?)?,
                    len,
                );
                if method == "slice" {
                    // Native's second argument is not a JavaScript end index:
                    // slice(0,3) and slice(1,3) both copy two slots. A negative
                    // value is relative to the remaining tail; the final slot
                    // is excluded even when this argument is omitted.
                    let remaining = len - start;
                    let count = args
                        .get(1)
                        .map(index)
                        .transpose()?
                        .map_or(remaining, |n| bound(n, remaining))
                        .saturating_sub(1);
                    (start, count, &args[0..0])
                } else {
                    let remaining = len - start;
                    let count = args
                        .get(1)
                        .map(index)
                        .transpose()?
                        .map_or(remaining, |n| bound(n, remaining));
                    (start, count, args.get(2..).unwrap_or_default())
                }
            }
            "Delete" => {
                let i = index(args.first().ok_or_else(super::boxed_scalar::mismatch)?)?;
                let Ok(i) = usize::try_from(i) else {
                    return Ok(Value::Null);
                };
                if i >= len {
                    return Ok(Value::Null);
                }
                // Removing the final item is a common stack operation.
                // There is no tail to rebuild, even for an OID-indexed array.
                if i == len - 1 {
                    drop(map);
                    self.numeric_arrays.invalidate(&owner);
                    let mut a = owner.borrow_mut();
                    a.insert("length".into(), Value::numeric((len - 1) as f64));
                    return Ok(a.remove(&i.to_string()).unwrap_or(Value::Null));
                }
                (i, 1, &args[0..0])
            }
            "shift" => (0, usize::from(len != 0), &args[0..0]),
            "reverse" => (0, 0, &args[0..0]),
            _ => return Err("Unknown array mutation".into()),
        };
        let next = len
            .checked_sub(count)
            .and_then(|n| n.checked_add(inserted.len()))
            .filter(|n| *n <= u32::MAX as usize)
            .ok_or("KS array index overflow")?;
        // Visit present slots only: a sparse array may have a large length.
        // Build the replacement before publishing it, so cancellation leaves
        // the original array and its cached numeric index consistent.
        let mut replacement = HashMap::new();
        let mut removed = HashMap::new();
        replacement
            .try_reserve(map.len().saturating_add(inserted.len()))
            .map_err(|e| format!("Array allocation: {e}"))?;
        for (key, value) in map.iter() {
            self.tick()?;
            let Some(i) = array_index(key, len) else {
                if key != "length" {
                    replacement.insert(key.clone(), value.clone());
                }
                continue;
            };
            if method == "reverse" {
                replacement.insert((len - 1 - i).to_string(), value.clone());
            } else if i >= start && i - start < count {
                removed.insert((i - start).to_string(), value.clone());
            } else if method != "slice" {
                let target = if i < start {
                    i
                } else {
                    i - count + inserted.len()
                };
                replacement.insert(target.to_string(), value.clone());
            }
        }
        if method == "slice" {
            return Ok(array(removed, count));
        }
        for (i, value) in inserted.iter().enumerate() {
            self.tick()?;
            replacement.insert((start + i).to_string(), value.clone());
        }
        replacement.insert("length".into(), Value::numeric(next as f64));
        drop(map);
        self.numeric_arrays.invalidate(&owner);
        *owner.borrow_mut() = replacement;
        Ok(match method {
            "reverse" => Value::Null,
            "shift" | "Delete" => removed.remove("0").unwrap_or(Value::Null),
            _ => array(removed, count),
        })
    }
}
