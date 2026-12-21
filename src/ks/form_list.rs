//! Embedded form lists retain their contents until the HTML writer selects a
//! page. Queries, annotations, exports and tab visibility use the full list.
use super::{
    record_list::{ListIds, RecordList},
    Fault, Runtime, Value,
};
use std::rc::Rc;

impl Runtime<'_> {
    pub(super) fn form_list_value(&self, value: Value) -> Result<Value, Fault> {
        if let Value::Host(rows @ crate::ks::host::Handle::Rows(_)) = value {
            let (scope, area, ids) = rows.list_snapshot()?;
            // SQL already imposed the requested order. An empty order vector
            // here would make the HTML writer sort the result again by name.
            Ok(Value::List(Rc::new(
                super::super::shared_cell::LocalCell::new(RecordList {
                    scope,
                    area,
                    order: Some(vec![u16::MAX]),
                    conditions: vec![],
                    condition_error: [0; 3],
                    literal_substrings: vec![],
                    query_all: false,
                    ids: ListIds::new(Some(ids)),
                }),
            )))
        } else {
            Ok(value)
        }
    }
    pub(super) fn list_attribute_values(&self, scope: u32, args: &[Value]) -> Result<Value, Fault> {
        let [Value::List(list), attr] = args else {
            return Err("FindAllValuesByAttribute expects a List and attribute number".into());
        };
        let list = list.borrow();
        if list.scope != scope {
            return Err("List belongs to another database".into());
        }
        let n = attr.number()?;
        if !n.is_finite() || n.fract() != 0.0 || !(1.0..=65535.0).contains(&n) {
            return Err("Invalid classifier attribute".into());
        }
        let host = self
            .dbhost
            .as_ref()
            .ok_or("Classifier requires database")?
            .borrow();
        let schema = host.shared_schema(scope)?;
        let definition = schema
            .areas
            .get(&list.area)
            .and_then(|a| a.fields.get(&(n as u16)))
            .ok_or("Classifier attribute absent")?;
        if definition.kind != 5 {
            return Err("Classifier attribute is not a link".into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for oid in self.list_ids(&list)? {
            crate::execution::check()?;
            if let Some(record) = host.read(scope, oid)? {
                for field in record
                    .fields
                    .iter()
                    .filter(|f| f.id == n as u16 && f.wire_type == 5)
                {
                    if let crate::db::fields::Value::Integer(id) = field.value {
                        if id != 0 && seen.insert(id) {
                            ids.push(id);
                        }
                    }
                }
            }
        }
        Ok(Value::List(Rc::new(
            super::super::shared_cell::LocalCell::new(RecordList {
                scope,
                area: definition.reference,
                order: None,
                conditions: vec![],
                condition_error: [0; 3],
                literal_substrings: vec![],
                query_all: false,
                ids: ListIds::new(Some(ids)),
            }),
        )))
    }
    /// The HTML writer hands a detached list to the script, so a sort or
    /// filter inside a converter cannot mutate the underlying field.
    pub(super) fn copy_form_list(&self, value: Value) -> Result<Value, Fault> {
        let Value::List(list) = self.form_list_value(value)? else {
            return Err("Expected form list".into());
        };
        let copy = list.borrow().clone();
        Ok(Value::List(Rc::new(
            super::super::shared_cell::LocalCell::new(copy),
        )))
    }
}
