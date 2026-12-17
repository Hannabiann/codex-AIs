//! A KS schema object owns a snapshot, not a live database or mount.
//! Separate lookups produce distinct KS objects; aliases keep their identity.
//! Only the requested member is materialized, including mutable KS strings.
use super::Value;
use crate::db::schema::Schema;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
enum Entry {
    Areas,
    Area(u16),
    Field(u16, u16),
}

#[derive(Clone)]
pub(super) struct View {
    schema: Arc<Schema>,
    entry: Entry,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.entry.fmt(f)
    }
}

fn numeric(key: &str) -> Option<u16> {
    // The host uses unsigned decimal names and a 16-bit slot. Empty
    // subscripts address slot 0. Signed *string* keys are ordinary names.
    if key.is_empty() {
        return Some(0);
    }
    key.as_bytes()[0]
        .is_ascii_digit()
        .then(|| key.parse::<u32>().ok().map(|n| n as u16))
        .flatten()
}

impl View {
    pub(super) fn root(schema: Arc<Schema>) -> Value {
        Value::Definition(Arc::new(Self {
            schema,
            entry: Entry::Areas,
        }))
    }

    fn child(&self, entry: Entry) -> Value {
        Value::Definition(Arc::new(Self {
            schema: self.schema.clone(),
            entry,
        }))
    }

    pub(super) fn type_name(&self) -> &'static str {
        match self.entry {
            Entry::Areas => "DefAreas",
            Entry::Area(_) => "DefArea",
            Entry::Field(..) => "DefField",
        }
    }

    pub(super) fn field_source(&self) -> Option<(&Arc<Schema>, u16)> {
        match self.entry {
            Entry::Area(id) => Some((&self.schema, id)),
            _ => None,
        }
    }

    pub(super) fn area_source(&self) -> Option<&Schema> {
        matches!(self.entry, Entry::Areas).then_some(&self.schema)
    }

    pub(super) fn keys(&self) -> Vec<Value> {
        let key = |id: &u16| Value::integer(i64::from(*id));
        match self.entry {
            Entry::Areas => self.schema.areas.keys().map(key).collect(),
            Entry::Area(id) => self.schema.areas[&id].fields.keys().map(key).collect(),
            Entry::Field(..) => Vec::new(),
        }
    }

    // The KS "in" operator asks for a named property, not an index.
    // Link exists on every DefField, although its value can be undefined.
    pub(super) fn contains(&self, name: &str) -> bool {
        match self.entry {
            Entry::Areas => self.schema.areas.values().any(|area| area.name == name),
            Entry::Area(id) => {
                matches!(name, "Name" | "Area" | "Tag")
                    || self.schema.areas[&id]
                        .fields
                        .values()
                        .any(|field| field.name == name)
            }
            Entry::Field(..) => matches!(name, "Name" | "Attr" | "Type" | "Tag" | "Link"),
        }
    }

    pub(super) fn member(&self, key: &str) -> Value {
        let number = |n: u16| Value::integer(i64::from(n));
        match self.entry {
            Entry::Areas => {
                let areas = &self.schema.areas;
                let area = match numeric(key) {
                    Some(id) => areas.get(&id),
                    None => areas.values().rev().find(|area| area.name == key),
                };
                area.map_or(Value::Null, |area| self.child(Entry::Area(area.id)))
            }
            Entry::Area(id) => {
                let area = &self.schema.areas[&id];
                match key {
                    "Name" => Value::String(area.name.clone().into()),
                    "Area" => number(area.id),
                    "Tag" => number(area.flags),
                    _ => {
                        let field = match numeric(key) {
                            Some(attr) => area.fields.get(&attr),
                            None => area.fields.values().rev().find(|field| field.name == key),
                        };
                        field.map_or(Value::Null, |field| self.child(Entry::Field(id, field.id)))
                    }
                }
            }
            Entry::Field(id, attr) => {
                let field = &self.schema.areas[&id].fields[&attr];
                match key {
                    "Name" => Value::String(field.name.clone().into()),
                    "Attr" => number(field.id),
                    "Type" => number(field.kind),
                    "Tag" => number(field.flags),
                    "Link" if field.kind == 5 => number(field.reference),
                    _ => Value::Null,
                }
            }
        }
    }
}
