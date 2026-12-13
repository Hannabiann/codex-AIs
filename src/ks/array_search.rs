//! Scalar Array.search used by the original mp_addArray helper.
use super::{array_index, shared_graph, Fault, Object, Runtime, Value};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

struct NumericIndex {
    owner: Weak<RefCell<HashMap<String, Value>>>,
    len: usize,
    first: HashMap<i64, usize>,
}
#[derive(Default)]
pub(super) struct NumericSearchCache {
    entries: HashMap<usize, NumericIndex>,
    keys: usize,
}
fn integer_value(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.integer(),
        _ => None,
    }
}
fn position(found: Option<usize>) -> Value {
    found.map_or(Value::Null, |i| Value::numeric(i as f64))
}
fn matches_text(item: &Value, text: &str) -> Result<bool, Fault> {
    if !search_scalar(item) {
        return Err(
            "Array.search string conversion of host/object values is not implemented".into(),
        );
    }
    Ok(item.text() == text)
}
fn search_scalar(v: &Value) -> bool {
    // The document's lifecycle does not change its native string conversion.
    // New/draft documents must participate just like mounted documents.
    matches!(
        v,
        Value::Number(_)
            | Value::Scalar(_)
            | Value::String(_)
            | Value::Date(_)
            | Value::Null
            | Value::Bool(_)
            | Value::StoredField(_)
            | Value::WritableField(_)
            | Value::Decimal(_)
            | Value::Document(..)
            | Value::TempDocument(_)
            | Value::EditDocument(_)
    )
}
impl NumericSearchCache {
    pub(super) fn indexed_values(&self) -> usize {
        self.keys
    }
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.keys = 0;
    }
    pub(super) fn invalidate(&mut self, array: &Object) {
        if let Some(old) = self.entries.remove(&(Rc::as_ptr(array) as usize)) {
            self.keys -= old.first.len();
        }
    }
    pub(super) fn append(&mut self, array: &Object, len: usize, values: &[Value]) {
        let id = Rc::as_ptr(array) as usize;
        if self.keys.saturating_add(values.len()) > 1_000_000 {
            self.clear();
            return;
        }
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        if entry.len != len
            || entry.owner.upgrade().is_none()
            || values.iter().any(|v| integer_value(v).is_none())
        {
            self.invalidate(array);
            return;
        }
        let before = entry.first.len();
        for (offset, value) in values.iter().enumerate() {
            entry
                .first
                .entry(integer_value(value).unwrap())
                .or_insert(len + offset);
        }
        self.keys += entry.first.len() - before;
        entry.len += values.len();
    }
    // None selects the scalar walk. Some(undefined) is a cached miss.
    fn find(&mut self, array: &Object, len: usize, needle: i64) -> Result<Option<Value>, Fault> {
        if !(128..=1_000_000).contains(&len) {
            return Ok(None);
        }
        if shared_graph::is_shared(array) {
            self.invalidate(array);
            return Ok(None);
        }
        let id = Rc::as_ptr(array) as usize;
        if let Some(entry) = self.entries.get(&id) {
            if entry.len == len
                && entry
                    .owner
                    .upgrade()
                    .is_some_and(|owner| Rc::ptr_eq(&owner, array))
            {
                return Ok(Some(position(entry.first.get(&needle).copied())));
            }
        }
        self.invalidate(array);
        // Only dense, purely numeric arrays qualify. Sparse arrays and native
        // conversions retain the original search path. Cache capacity only
        // controls retention, never the number of values scripts can hold.
        let map = array.borrow();
        if map.len() <= len {
            return Ok(None);
        }
        let mut first = HashMap::new();
        let mut count = 0;
        for (slot, (key, value)) in map.iter().enumerate() {
            if slot & 255 == 0 {
                crate::execution::check()?;
            }
            if let Some(i) = array_index(key, len) {
                let Some(n) = integer_value(value) else {
                    return Ok(None);
                };
                first
                    .entry(n)
                    .and_modify(|old: &mut usize| *old = (*old).min(i))
                    .or_insert(i);
                count += 1;
            }
        }
        if count != len {
            return Ok(None);
        }
        if self.entries.len() >= 128 || self.keys + first.len() > 1_000_000 {
            self.clear();
        }
        let result = first.get(&needle).copied();
        self.keys += first.len();
        self.entries.insert(
            id,
            NumericIndex {
                owner: Rc::downgrade(array),
                len,
                first,
            },
        );
        Ok(Some(position(result)))
    }
}

impl Runtime<'_> {
    pub(super) fn array_search(&mut self, array: Object, args: &[Value]) -> Result<Value, Fault> {
        let needle = args
            .first()
            .ok_or_else(|| Fault::api(7010, "Unknown method"))?;
        // ScriptArrayObject integer needles compare the integer
        // payload; other needles compare string representations. Extra
        // arguments are ignored by the native one-argument operation.
        let integer = integer_value(needle);
        if !search_scalar(needle) {
            return Err("Array.search conversion of this value is not implemented".into());
        }
        let map = array.borrow();
        let len = map.get("length").ok_or("array length missing")?.number()? as usize;
        // OID membership is the hot operation of a linked deletion walk.
        // Inspect existing scalar values directly: no temporary string/index
        // allocation for each visited object. Missing slots are null, so they
        // cannot match a nonzero integer. Keep the lowest canonical index.
        if let Some(n) = integer {
            if let Some(result) = self.numeric_arrays.find(&array, len, n)? {
                return Ok(result);
            }
            if n != 0 {
                let mut first: Option<usize> = None;
                for (key, value) in map.iter() {
                    self.tick()?;
                    let same = match value {
                        Value::Number(v) => v.integer() == Some(n),
                        Value::Bool(v) => i64::from(*v) == n,
                        _ => false,
                    };
                    if same {
                        if let Some(i) = array_index(key, len) {
                            first = Some(first.map_or(i, |old| old.min(i)));
                        }
                    }
                }
                return Ok(position(first));
            }
        }
        let text = integer.is_none().then(|| needle.text());
        // A nonempty string can never match a hole. Keep conversion in
        // index order, even when the keys are OIDs hundreds of millions apart.
        if let Some(target) = text
            .as_deref()
            .filter(|s| !s.is_empty() && len > map.len().saturating_mul(4))
        {
            let mut slots = Vec::with_capacity(map.len());
            for (key, item) in map.iter() {
                self.tick()?;
                if let Some(i) = array_index(key, len) {
                    slots.push((i, item));
                }
            }
            slots.sort_unstable_by_key(|(i, _)| *i);
            for (i, item) in slots {
                self.tick()?;
                if matches_text(item, target)? {
                    return Ok(position(Some(i)));
                }
            }
            return Ok(Value::Null);
        }
        for i in 0..len {
            self.tick()?;
            let item = map.get(&i.to_string()).unwrap_or(&Value::Null);
            let found = match (&text, item) {
                (None, Value::Number(b)) => b.integer() == Some(0),
                (None, Value::Bool(b)) => !b,
                (None, Value::Null) => true,
                (None, _) => false,
                (Some(s), _) => matches_text(item, s)?,
            };
            if found {
                return Ok(Value::numeric(i as f64));
            }
        }
        Ok(Value::Null)
    }
}
