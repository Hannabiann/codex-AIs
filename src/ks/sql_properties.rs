//! KS extensions on query results. A statement owns one result for each
//! successful execution. getResultSet() copies its cursor, including the
//! identity shared by all copies, but does not share the position.
use super::{shared_graph, Fault, Object, Value};
use crate::ks::host::{self, Handle};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{Arc, Weak},
};

struct Entry {
    owner: Weak<()>,
    fields: Object,
}

// Keep Rc values in the current interpreter. Only the identity can be sent
// to another executor, with properties exported by the normal shared graph.
#[derive(Default)]
pub(super) struct Results {
    entries: RefCell<HashMap<usize, Entry>>,
}

impl Results {
    pub(super) fn find(&self, handle: &Handle) -> Option<Object> {
        if self.entries.borrow().is_empty() {
            return None;
        }
        let owner = handle.result_owner()?;
        self.entries
            .borrow()
            .get(&(Arc::as_ptr(&owner) as usize))
            .map(|e| e.fields.clone())
    }

    pub(super) fn attach(&self, owner: &Arc<()>, fields: Object) {
        let mut entries = self.entries.borrow_mut();
        if entries.len() >= 128 && entries.len().is_multiple_of(128) {
            entries.retain(|_, entry| entry.owner.strong_count() != 0);
        }
        entries.insert(
            Arc::as_ptr(owner) as usize,
            Entry {
                owner: Arc::downgrade(owner),
                fields,
            },
        );
    }

    pub(super) fn properties(&self, handle: &Handle) -> Option<Object> {
        Some(self.for_owner(&handle.result_owner()?))
    }

    pub(super) fn for_owner(&self, owner: &Arc<()>) -> Object {
        let ptr = Arc::as_ptr(owner) as usize;
        if let Some(entry) = self.entries.borrow().get(&ptr) {
            return entry.fields.clone();
        }
        let fields = Object::default();
        self.attach(owner, fields.clone());
        fields
    }

    pub(super) fn retain(&self, live: &HashSet<usize>) {
        self.entries.borrow_mut().retain(|_, entry| {
            live.contains(&(Rc::as_ptr(&entry.fields) as usize)) && entry.owner.strong_count() != 0
        });
    }

    pub(super) fn get(&self, handle: &Handle, key: &str) -> Result<Option<Value>, Fault> {
        let Some(fields) = self.find(handle) else {
            return Ok(None);
        };
        shared_graph::refresh(&fields)?;
        let value = fields.borrow().get(key).cloned();
        Ok(value)
    }

    pub(super) fn assign(&self, handle: &Handle, key: String, value: Value) -> Result<(), Fault> {
        if !matches!(handle, Handle::Rows(_)) || matches!(key.as_str(), "toString" | "valueOf") {
            return Err(Fault::api(7010, ""));
        }
        if row_builtin(&key) {
            return Err(Fault::api(7012, ""));
        }
        let fields = self
            .properties(handle)
            .ok_or_else(|| Fault::api(7010, ""))?;
        let mutation = shared_graph::Mutation::begin(Some(&fields), Some(&key))?;
        mutation.finish(store(&fields, &key, Some(value)))
    }
}

pub(super) fn row_builtin(key: &str) -> bool {
    host::row_method(key)
        || matches!(
            key,
            "_Area" | "valueOf" | "toString" | "constructor" | "prototype"
        )
}

// A computed reference reserves a name even on read. Re-check while holding
// the mutation guard so an intervening assignment is never lost.
pub(super) fn reserve(fields: &Object, key: &str) -> Result<(), Fault> {
    shared_graph::refresh(fields)?;
    if fields.borrow().contains_key(key) {
        return Ok(());
    }
    let mutation = shared_graph::Mutation::begin(Some(fields), Some(key))?;
    mutation.finish(store(fields, key, None))
}

pub(super) fn store(fields: &Object, key: &str, value: Option<Value>) -> Result<(), Fault> {
    if key.contains('\0') {
        return Err(Fault::api(7010, ""));
    }
    let mut map = fields.borrow_mut();
    if let Some(old) = map.get_mut(key) {
        if let Some(v) = value {
            *old = v;
        }
    } else {
        if map.len() >= 10_000 {
            return Err("KS object member limit".into());
        }
        map.insert(key.to_owned(), value.unwrap_or(Value::Null));
    }
    Ok(())
}

pub(super) fn callable(value: Option<Value>) -> Result<Value, Fault> {
    match value {
        Some(v @ Value::Function(_)) => Ok(v),
        Some(_) => Err(Fault::api(7010, "")),
        None => Err(Fault::missing_method()),
    }
}
