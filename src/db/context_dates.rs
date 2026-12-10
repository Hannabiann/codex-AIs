//! Freeze membership/readers now; read date sort keys only when rows are used.
use crate::db::{fields::Value, mainkey::MainKey};
use crate::ks::database::ObjectRows;

#[derive(Debug)]
pub(super) struct DatePages {
    area: u16,
    attribute: u16,
    descending: bool,
    streams: Vec<(MainKey, Vec<u32>)>,
    rows: Option<Vec<u32>>,
    error: Option<String>,
}
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key { Date(i16, u8, u8), Stamp([u8; 8]) }

impl DatePages {
    pub(super) fn new(area: u16, attribute: u16, descending: bool) -> Self {
        Self { area, attribute, descending, streams: Vec::new(), rows: None, error: None }
    }
    pub(super) fn add(&mut self, tree: MainKey, ids: Vec<u32>) {
        self.streams.push((tree, ids));
    }
    fn fill(&mut self) -> Result<(), String> {
        if let Some(error) = &self.error { return Err(error.clone()); }
        if self.rows.is_some() { return Ok(()); }
        let result = self.sort();
        self.streams.clear();
        match result {
            Ok(rows) => { self.rows = Some(rows); Ok(()) }
            Err(error) => { self.error = Some(error.clone()); Err(error) }
        }
    }
    fn sort(&mut self) -> Result<Vec<u32>, String> {
        let mut keys = Vec::new();
        for (tree, ids) in &mut self.streams {
            let entries = tree.lookup_many(ids)?;
            if entries.len() != ids.len() { return Err("SQL date cursor object missing".into()); }
            for entry in entries {
                crate::execution::check()?;
                if entry.block == u32::MAX { return Err("SQL date cursor object deleted".into()); }
                let record = tree.record_attributes(entry)?.0;
                if record.area != self.area { return Err("SQL date cursor area changed".into()); }
                let mut values = std::collections::BTreeSet::new();
                for field in record.fields.iter().filter(|f| f.id == self.attribute) {
                    values.insert(match &field.value {
                        Value::Date(v) => Key::Date(i16::from_le_bytes([v[0], v[1]]), v[2], v[3]),
                        Value::Timestamp(v) => Key::Stamp(*v),
                        _ => return Err("SQL date cursor field type changed".into()),
                    });
                }
                if values.is_empty() { keys.push((entry.oid, None)); }
                else { keys.extend(values.into_iter().map(|value| (entry.oid, Some(value)))); }
            }
        }
        keys.sort_unstable_by(|(a, ak), (b, bk)| {
            let order = match (ak, bk) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, _) => std::cmp::Ordering::Greater,
                (_, None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => {
                    let order = a.cmp(b);
                    if self.descending { order.reverse() } else { order }
                }
            };
            order.then_with(|| a.cmp(b))
        });
        // The native ordered cursor retains separate keys of one object but
        // suppresses adjacent repetitions of its OID, just like KODEKS_DOCLIST.
        let mut rows: Vec<_> = keys.into_iter().map(|(oid, _)| oid).collect();
        rows.dedup();
        Ok(rows)
    }
}
impl ObjectRows for DatePages {
    fn row(&mut self, position: usize) -> Result<Option<u32>, String> {
        self.fill()?; Ok(self.rows.as_ref().unwrap().get(position).copied())
    }
    fn all(&mut self) -> Result<Vec<u32>, String> {
        self.fill()?; Ok(self.rows.as_ref().unwrap().clone())
    }
    fn len(&mut self) -> Result<usize, String> {
        self.fill()?; Ok(self.rows.as_ref().unwrap().len())
    }
    fn failed(&self) -> bool { self.error.is_some() }
}
