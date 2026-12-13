//! Read-only view of the active config.db4 Web registry branch.
use super::{decode, fields::Record};
use std::{collections::{BTreeMap, HashMap, HashSet}, sync::Arc};

/// Registry strings are stored as consecutive 255-byte attribute-4 chunks.
/// Unlike an ordinary multivalued document field, QueryValue joins them.
pub(crate) fn string_value(record: &Record) -> Option<String> {
    let mut chunks = record.fields.iter().filter_map(|f| match &f.value {
        super::fields::Value::String(bytes) if f.id == 4 && f.wire_type == 2 => {
            Some(bytes.as_slice())
        }
        _ => None,
    });
    let mut value = chunks.next()?.to_vec();
    for chunk in chunks {
        value.extend_from_slice(chunk);
    }
    Some(decode(&value))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub oid: u32,
    pub name: String,
    pub kind: String,
    pub value: String,
}
impl Entry {
    pub fn current_value(&self, data_root: Option<&str>, web_root: bool) -> Result<String, String> {
        let Some(root) = data_root.filter(|_| {
            web_root
                && super::writer::epoch() != 0
                && super::writer::counters::NAMES
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&self.name))
        }) else {
            return Ok(self.value.clone());
        };
        let path = std::path::Path::new(root)
            .join("config.db4")
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if super::writer::generation(&path) == 0 {
            return Ok(self.value.clone());
        }
        let record =
            super::read_file_oid(&path, self.oid)?.ok_or("registration counter missing")?;
        string_value(&record).ok_or_else(|| "invalid registration counter".into())
    }
}
#[derive(Debug, Clone)]
pub struct Key {
    pub name: String,
    pub children: Vec<u32>,
    pub values: Vec<Entry>,
}
#[derive(Debug, Clone, Default)]
pub struct Registry {
    pub root: u32,
    // KS views and clean DB4 transactions share the decoded tree. The first
    // change in a transaction detaches it from every other view.
    keys: Arc<BTreeMap<u32, Key>>,
}
impl Registry {
    pub(crate) fn contains(&self, id: u32) -> bool { self.keys.contains_key(&id) }
    pub(crate) fn remove_keys(&mut self, ids: &HashSet<u32>) {
        let keys = Arc::make_mut(&mut self.keys);
        keys.retain(|id, _| !ids.contains(id));
        for key in keys.values_mut() { key.children.retain(|id| !ids.contains(id)); }
    }
    pub(crate) fn child(&self, parent:u32, name:&str) -> Result<Option<u32>,String> {
        let mut found=None;
        for id in &self.key(parent)?.children {
            if self.key(*id)?.name.to_lowercase()==name.to_lowercase() {
                if found.replace(*id).is_some(){return Err("ambiguous registry key".into());}
            }
        }
        Ok(found)
    }
    pub(crate) fn insert_key(&mut self,parent:u32,id:u32,name:&str)->Result<(),String>{
        if self.keys.contains_key(&id){return Err("registry key already exists".into());}
        let keys = Arc::make_mut(&mut self.keys);
        let children = &mut keys.get_mut(&parent).ok_or("registry parent absent")?.children;
        children.push(id); children.sort_unstable();
        keys.insert(id,Key{name:name.into(),children:Vec::new(),values:Vec::new()});
        Ok(())
    }
    pub(crate) fn remove_value(&mut self,parent:u32,name:&str)->Result<(),String>{
        Arc::make_mut(&mut self.keys).get_mut(&parent).ok_or("registry parent absent")?.values.retain(|e|e.name.to_lowercase()!=name.to_lowercase()); Ok(())
    }
    pub(crate) fn insert_value(&mut self,parent:u32,value:Entry)->Result<(),String>{
        self.remove_value(parent,&value.name)?;
        let key=Arc::make_mut(&mut self.keys).get_mut(&parent).ok_or("registry parent absent")?;
        key.values.push(value);key.values.sort_by_key(|e|e.oid);Ok(())
    }
    pub fn from_records(records: &[Record], root: u32) -> Result<Self, String> {
        // Native QueryValue intersects name and parent, then reads
        // result index zero. DB4 result OIDs are ascending.
        let mut records: Vec<_> = records.iter().collect();
        records.sort_by_key(|r| r.integer(0x400));
        // Keep the first record for each OID and the stable OID order within
        // each parent, without rescanning all records for every child key.
        let mut by_oid = HashMap::with_capacity(records.len());
        let mut children: HashMap<u32, Vec<&Record>> = HashMap::new();
        for record in records {
            if let Some(oid) = record.integer(0x400) {
                by_oid.entry(oid).or_insert(record);
            }
            if let Some(parent) = record.integer(3) {
                children.entry(parent).or_default().push(record);
            }
        }
        let mut keys = BTreeMap::new();
        let mut pending = vec![root];
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                return Err("registry key cycle or duplicate".into());
            }
            if seen.len() > 10000 {
                return Err("registry key limit".into());
            }
            let source = by_oid.get(&id).ok_or("registry key absent")?;
            let name = source
                .string(1)
                .map(decode)
                .ok_or("registry key name missing")?;
            let mut key = Key {
                name,
                children: Vec::new(),
                values: Vec::new(),
            };
            for r in children.remove(&id).unwrap_or_default() {
                let name = r
                    .string(1)
                    .map(decode)
                    .ok_or("registry child name missing")?;
                let value = string_value(r);
                if let Some(value) = value {
                    key.values.push(Entry {
                        oid: r.integer(0x400).ok_or("registry value OID missing")?,
                        name,
                        kind: r
                            .string(5)
                            .map(decode)
                            .unwrap_or_else(|| "<missing>".into()),
                        value,
                    });
                } else {
                    let child = r.integer(0x400).ok_or("registry child OID missing")?;
                    key.children.push(child);
                    pending.push(child);
                }
            }
            keys.insert(id, key);
        }
        Ok(Self { root, keys: Arc::new(keys) })
    }
    pub fn key(&self, id: u32) -> Result<&Key, String> {
        self.keys
            .get(&id)
            .ok_or_else(|| "invalid registry key".into())
    }
    // Native OpenKey/CreateKey resolve from the database root, not the receiver.
    // Only the active Web subtree is exposed; other branches are not synthesized.
    pub fn open(&self, path: &str) -> Result<Option<u32>, String> {
        if path.len() > 4096 || path.contains('\0') {
            return Err("registry path limit/invalid path".into());
        }
        let parts: Vec<_> = path.split('\\').filter(|p| !p.is_empty()).collect();
        if parts.len() < 3
            || !parts[0].eq_ignore_ascii_case("SOFTWARE")
            || !parts[1].eq_ignore_ascii_case("Kodeks")
            || !parts[2].eq_ignore_ascii_case("Web")
        {
            return Err("registry access outside SOFTWARE\\Kodeks\\Web is not implemented".into());
        }
        let mut id = self.root;
        for part in &parts[3..] {
            let mut next = None;
            for child in &self.key(id)?.children {
                if self.key(*child)?.name.to_lowercase() == part.to_lowercase() {
                    if next.is_some() {
                        return Err(format!("ambiguous registry key: {part}"));
                    }
                    next = Some(*child);
                }
            }
            let Some(found) = next else {
                return Ok(None);
            };
            id = found;
        }
        Ok(Some(id))
    }
    /// Native RegWork::OpenKey leaves the output at the last
    /// resolved component when a later component is missing. Keep this
    /// read contract separate from exact `open`, used to authorize writes.
    pub(crate) fn open_for_script(&self, path: &str) -> Result<Option<u32>, String> {
        if path.len() > 4096 || path.contains('\0') {
            return Err("invalid registry path".into());
        }
        let mut parts = path.strip_prefix('\\').unwrap_or(path).split('\\');
        for expected in ["SOFTWARE", "Kodeks", "Web"] {
            if !parts.next().is_some_and(|p| p.eq_ignore_ascii_case(expected)) {
                // No valid handle within the mounted Web registry. Native
                // returns an object with an uninitialized key in this case.
                return Ok(None);
            }
        }
        let mut id = self.root;
        for part in parts {
            if part.is_empty() { break; }
            let Some(child) = self.child(id, part)? else { break; };
            id = child;
        }
        Ok(Some(id))
    }
    pub fn query(&self, id: u32, name: &str) -> Result<Option<&Entry>, String> {
        // Native QueryValue resolves names case-insensitively. For example,
        // ~brasExchangeTasks asks for restarttime, stored as restartTime.
        // Preserve ascending-OID precedence when differently cased names repeat.
        let Some(key) = self.keys.get(&id) else { return Ok(None); };
        let name = name.to_lowercase();
        Ok(key
            .values
            .iter()
            .find(|e| e.name.to_lowercase() == name))
    }
}
