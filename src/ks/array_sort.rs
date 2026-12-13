//! Native KS Array.sort. Split by logical length, including absent slots.
use super::{array_index, boxed_scalar, Fault, Function, Number, Object, Runtime, Value};
use std::rc::Rc;

// The first index is a logical position, the second addresses an immutable
// value. A merge moves only pairs of indices, not KS objects or OID-sized gaps.
type Slot = (usize, usize);

struct Sort<'a> {
    values: Vec<Value>,
    scratch: Vec<Slot>,
    compare: Option<&'a Rc<Function>>,
}

impl Runtime<'_> {
    pub(super) fn array_sort(&mut self, owner: Object, args: &[Value]) -> Result<Value, Fault> {
        let compare = match args.first() {
            None => None,
            Some(Value::Function(f)) => Some(f),
            _ => return Err(boxed_scalar::mismatch()),
        };
        let map = owner.borrow();
        let len = map["length"].number()? as usize;
        if len < 2 {
            return Ok(Value::Null);
        }
        let mut slots = Vec::with_capacity(map.len());
        let mut values = Vec::with_capacity(map.len());
        for (key, value) in map.iter() {
            self.tick()?;
            if let Some(i) = array_index(key, len) {
                slots.push((i, values.len()));
                values.push(value.clone());
            }
        }
        drop(map);
        slots.sort_unstable_by_key(|&(i, _)| i);
        let mut sort = Sort {
            values,
            scratch: Vec::with_capacity(slots.len()),
            compare,
        };
        // kodweb detaches the list during comparison. Any alias accessed by
        // the callback sees an empty array, even if it is in Request.PathObject.
        self.numeric_arrays.invalidate(&owner);
        let detached = if compare.is_some() {
            Some(owner.replace(std::collections::HashMap::from([(
                "length".into(),
                Value::integer(0),
            )])))
        } else {
            None
        };
        let result = sort.range(self, &mut slots, 0, len);
        self.numeric_arrays.invalidate(&owner);
        if let Some(original) = detached {
            *owner.borrow_mut() = original;
        }
        // A script exception exposes the partially merged list to catch.
        // On host cancellation leave the original contents intact.
        if matches!(result, Ok(()) | Err(Fault::Script(_))) {
            let mut map = owner.borrow_mut();
            map.retain(|key, _| array_index(key, len).is_none());
            for (pos, source) in slots {
                map.insert(
                    pos.to_string(),
                    std::mem::replace(&mut sort.values[source], Value::Null),
                );
            }
        }
        result.map(|()| Value::Null)
    }
}

impl Sort<'_> {
    fn left_first(
        &self,
        rt: &mut Runtime<'_>,
        left: Option<usize>,
        right: Option<usize>,
    ) -> Result<bool, Fault> {
        let x = left.map_or(&Value::Null, |i| &self.values[i]);
        let y = right.map_or(&Value::Null, |i| &self.values[i]);
        if let Some(f) = self.compare {
            let result = rt.invoke_values(
                f.clone(),
                &[x.clone(), y.clone()],
                None,
                "Array.sort comparator".into(),
            )?;
            return Ok(boxed_scalar::host_integer(&result)? <= 0);
        }
        // The default comparator chooses the right side for non-Integer pairs.
        Ok(
            matches!((x, y), (Value::Number(Number::Integer(a)), Value::Number(Number::Integer(b))) if a <= b),
        )
    }

    // At most 32 levels for KS's 32-bit array lengths. The split point and
    // left-to-right traversal are observable when the comparator calls KS.
    fn range(
        &mut self,
        rt: &mut Runtime<'_>,
        slots: &mut [Slot],
        start: usize,
        end: usize,
    ) -> Result<(), Fault> {
        if end - start < 2 || (slots.is_empty() && self.compare.is_none()) {
            return Ok(());
        }
        let mid = start + (end - start) / 2;
        let split = slots.partition_point(|&(i, _)| i < mid);
        let (left, right) = slots.split_at_mut(split);
        self.range(rt, left, start, mid)?;
        self.range(rt, right, mid, end)?;

        self.scratch.clear();
        let (mut a, mut b) = (start, mid);
        let (mut l, mut r) = (0, 0);
        let mut result = Ok(());
        while a < mid && b < end {
            rt.tick()?;
            let x = left.get(l).filter(|&&(i, _)| i == a).map(|&(_, v)| v);
            let y = right.get(r).filter(|&&(i, _)| i == b).map(|&(_, v)| v);
            if self.compare.is_none() {
                if x.is_none() {
                    // A missing left slot always loses to the entire right tail.
                    self.scratch
                        .extend(right[r..].iter().map(|&(i, v)| (i - (mid - a), v)));
                    r = right.len();
                    b = end;
                    break;
                }
                if y.is_none() {
                    b = right.get(r).map_or(end, |&(i, _)| i);
                    continue;
                }
            }
            let target = a + (b - mid);
            match self.left_first(rt, x, y) {
                Ok(true) => {
                    if let Some(v) = x {
                        self.scratch.push((target, v));
                        l += 1;
                    }
                    a += 1;
                }
                Ok(false) => {
                    if let Some(v) = y {
                        self.scratch.push((target, v));
                        r += 1;
                    }
                    b += 1;
                }
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        // On failure keep the merged prefix followed by both remaining tails
        // in order. Never duplicate an item or lose one on comparator failure.
        self.scratch
            .extend(left[l..].iter().map(|&(i, v)| (i + (b - mid), v)));
        self.scratch.extend_from_slice(&right[r..]);
        slots.copy_from_slice(&self.scratch);
        result
    }
}
