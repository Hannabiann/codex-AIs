//! One config.db4 publication for a native system-settings submission.
use super::*;
use crate::db::{
    mainkey::MainKey,
    registry::{Entry, Registry},
};
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf, sync::Arc};

// CreateKey is also how KS libraries open existing settings. Keep at most
// one decoded base image, never a transaction's edits or its publication state.
const MAX_CACHED_IMAGE: usize = 8 * 1024 * 1024;
static LAST_CONFIG: Mutex<Option<Decoded>> = Mutex::new(None);

struct Decoded {
    path: PathBuf,
    image: Arc<Vec<u8>>,
    records: Arc<BTreeMap<u32, Record>>,
    occupied: Arc<BTreeSet<u32>>,
    registry: Registry,
    next: u32,
    revision: u32,
}

pub(crate) struct Transaction {
    path: PathBuf,
    before: Arc<Vec<u8>>,
    records: Arc<BTreeMap<u32, Record>>,
    changes: BTreeMap<u32, Record>,
    deleted: BTreeMap<u32, bool>,
    unindexed_titles: std::collections::BTreeSet<u32>,
    next: u32,
    occupied: Arc<BTreeSet<u32>>,
    revision: u32,
    pub registry: Registry,
}

fn encoded(s: &str) -> Result<Vec<u8>, String> {
    let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(s);
    if bad || s.contains('\0') {
        return Err("Настройка содержит недопустимые символы".into());
    }
    Ok(bytes.into_owned())
}
fn string(id: u16, text: &[u8]) -> Field {
    Field {
        id,
        wire_type: 2,
        value: Value::String(text.to_vec()),
    }
}
fn link(id: u16, value: u32) -> Field {
    Field {
        id,
        wire_type: 5,
        value: Value::Integer(value),
    }
}

impl Decoded {
    fn parse(path: PathBuf, image: Arc<Vec<u8>>, root: u32) -> Result<Self, String> {
        let mut index = MainKey::from_image(image.clone())?;
        let entries = index.entries(100_000)?;
        let occupied = entries.iter().map(|e| e.oid).collect::<std::collections::BTreeSet<_>>();
        // Superseded MainKey records are not active registry values.
        let active = index
            .text_candidates(621, 1, |_| true)?
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        let mut records = BTreeMap::new();
        for entry in entries {
            if let Ok(r) = index.record(entry) {
                if r.area == 620 || r.area == 621 && active.contains(&entry.oid) {
                    records.insert(entry.oid, r);
                }
            } else if active.contains(&entry.oid) {
                return Err("active registry record cannot be read".into());
            }
        }
        let registry =
            Registry::from_records(&records.values().cloned().collect::<Vec<_>>(), root)?;
        // Native registry allocation reuses released OIDs. Retain occupancy
        // for every record, including unsupported/non-registry records, so
        // recycling a hole cannot overwrite an unrelated object.
        let next = records.keys().next().copied().ok_or("empty config.db4")?
            .checked_sub(1).ok_or("invalid registry OID range")?;
        Ok(Self {
            path,
            revision: crc32fast::hash(&image),
            image,
            records: Arc::new(records),
            occupied: Arc::new(occupied),
            next,
            registry,
        })
    }

    fn transaction(&self) -> Transaction {
        Transaction {
            path: self.path.clone(),
            before: self.image.clone(),
            revision: self.revision,
            records: self.records.clone(),
            occupied: self.occupied.clone(),
            registry: self.registry.clone(),
            next: self.next,
            changes: BTreeMap::new(),
            deleted: BTreeMap::new(),
            unindexed_titles: Default::default(),
        }
    }
}

impl Transaction {
    pub fn open(path: &Path, root: u32) -> Result<Self, String> {
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        ensure_recovered(&path)?;
        let image = {
            let _mutation = crate::execution::lock(&MUTATIONS)?;
            let _lock = volume_lock(&path)?;
            recover_locked(&path)?;
            check_volume_budget(&path)?;
            read_image(&path)?
        };
        // The image is immutable. Decode outside the write locks. Commit
        // still checks the entire original image under the publication lock.
        // A grouped write to unrelated volumes still sees the committed
        // config. Never share a private overlay or a pinned report image.
        if image.len() > MAX_CACHED_IMAGE || cascade::generation(&path).is_some() || report::active() {
            return Ok(Decoded::parse(path, image, root)?.transaction());
        }
        let mut last = crate::execution::lock(&LAST_CONFIG)?;
        if let Some(base) = last.as_ref() {
            // Neither timestamps, writer generations nor CRCs suffice when
            // the configuration may have been replaced outside this process.
            if base.path == path && base.registry.root == root && base.image == image {
                return Ok(base.transaction());
            }
        }
        let base = Decoded::parse(path, image, root)?;
        let transaction = base.transaction();
        *last = Some(base);
        Ok(transaction)
    }
    pub fn revision(&self) -> String {
        format!("{:08x}", self.revision)
    }
    fn allocate(&mut self) -> Result<u32, String> {
        loop {
            self.next = self.next.checked_add(1).ok_or("registry OID overflow")?;
            if Arc::make_mut(&mut self.occupied).insert(self.next) { break; }
        }
        self.deleted.remove(&self.next);
        Ok(self.next)
    }
    pub fn create_key(&mut self, path: &str) -> Result<(), String> {
        if self.registry.open(path)?.is_some() { return Ok(()); }
        let parts: Vec<_> = path.split('\\').filter(|s| !s.is_empty()).collect();
        let mut current = self.registry.root;
        for name in &parts[3..] {
            if let Some(id) = self.registry.child(current, name)? {
                current = id;
                continue;
            }
            let name_bytes = encoded(name)?;
            if name_bytes.is_empty() || name_bytes.len() > 255 {
                return Err("invalid registry key name".into());
            }
            let id = self.allocate()?;
            let mut record = Record {
                area: 620,
                flags: 5,
                fields: vec![string(1, &name_bytes), link(3, current), link(1024, id)].into(),
            };
            canonicalize(&mut record);
            self.registry.insert_key(current, id, name)?;
            self.changes.insert(id, record.clone());
            Arc::make_mut(&mut self.records).insert(id, record);
            // Native RegistryRoot.CreateKey updates the key-name and parent
            // indexes, but does not add the name to the full-text dictionary.
            // SetValue has a different indexing contract (see set below).
            self.unindexed_titles.insert(id);
            current = id;
        }
        Ok(())
    }
    pub fn set(
        &mut self,
        parent: u32,
        name: &str,
        kind: &str,
        value: Option<&str>,
    ) -> Result<(), String> {
        self.set_impl(parent, name, kind, value, false)
    }
    /// The KS registry wrapper has string/DWORD coercions distinct from host
    /// Config/SaveState. Callers have already converted the native DWORD.
    pub fn set_native(&mut self, parent: u32, name: &str, kind: &str, value: &str) -> Result<(), String> {
        self.set_impl(parent, name, kind, Some(value), true)
    }
    fn set_impl(&mut self, parent: u32, name: &str, kind: &str, value: Option<&str>, native: bool) -> Result<(), String> {
        self.registry.key(parent)?;
        let name_bytes = encoded(name)?;
        if (!native && name_bytes.is_empty())
            || name_bytes.len() > 255
            || !matches!(kind, "REG_SZ" | "REG_DWORD")
        {
            return Err("invalid registry value name/type".into());
        }
        let old = self.registry.query(parent, name)?.cloned();
        if old.as_ref().map(|e| (e.kind.as_str(), e.value.as_str())) == value.map(|v| (kind, v))
            && (!native || old.as_ref().is_some_and(|e| e.name == name)) {
            return Ok(());
        }
        let Some(value) = value else {
            if let Some(old) = old {
                self.changes.remove(&old.oid);
                self.deleted.insert(old.oid, false);
                Arc::make_mut(&mut self.records).remove(&old.oid);
                self.registry.remove_value(parent, name)?;
            }
            return Ok(());
        };
        let bytes = encoded(value)?;
        if bytes.len() > 65536 {
            return Err("registry value exceeds 64 KiB".into());
        }
        if kind == "REG_DWORD" && if native { value.parse::<u32>().is_err() } else { value.parse::<i32>().is_err() } {
            return Err("REG_DWORD requires a 32-bit integer".into());
        }
        if !native && parent == self.registry.root
            && counters::NAMES.iter().any(|n| n.eq_ignore_ascii_case(name))
            && !value.parse::<i32>().is_ok_and(|n| n > 0)
        {
            return Err("Номер должен быть от 1 до 2147483647".into());
        }
        let oid = match &old {
            Some(e) => e.oid,
            None => self.allocate()?,
        };
        self.unindexed_titles.remove(&oid);
        let mut record = if let Some(r) = self.records.get(&oid) {
            r.clone()
        } else {
            Record {
                area: 621,
                flags: 5,
                fields: vec![string(1, &name_bytes), link(3, parent), link(1024, oid)].into(),
            }
        };
        let fields = Arc::make_mut(&mut record.fields);
        fields.retain(|f| f.id != 4 && f.id != 5 && !(native && f.id == 1));
        if native { fields.push(string(1, &name_bytes)); }
        fields.push(string(5, kind.as_bytes()));
        if bytes.is_empty() {
            fields.push(string(4, &[]));
        } else {
            for chunk in bytes.chunks(255) {
                fields.push(string(4, chunk));
            }
        }
        canonicalize(&mut record);
        self.registry.insert_value(
            parent,
            Entry {
                oid,
                name: if native { name.into() } else { old.map_or_else(|| name.into(), |e| e.name) },
                kind: kind.into(),
                value: value.into(),
            },
        )?;
        self.changes.insert(oid, record.clone());
        Arc::make_mut(&mut self.records).insert(oid, record);
        Ok(())
    }
    pub fn delete_value(&mut self, parent: u32, name: &str) -> Result<(), String> {
        // The empty-name value can be enumerated, but native Query/DeleteValue
        // do not match it. Deleted handles also have no enumerable values.
        if name.is_empty() || !self.registry.contains(parent) { return Ok(()); }
        let ids = self.registry.key(parent)?.values.iter()
            .filter(|e| e.name.to_lowercase() == name.to_lowercase()).map(|e| e.oid).collect::<Vec<_>>();
        for oid in ids { self.erase(oid); }
        self.registry.remove_value(parent, name)
    }
    fn erase(&mut self, oid: u32) {
        self.changes.remove(&oid);
        // Key names are not full-text fields in the native registry. Do not
        // traverse unrelated word-index pages when removing a key either.
        if self.records.get(&oid).is_some_and(|r| r.area == 620) {
            self.unindexed_titles.insert(oid);
        } else { self.unindexed_titles.remove(&oid); }
        Arc::make_mut(&mut self.records).remove(&oid);
        self.deleted.insert(oid, false);
        Arc::make_mut(&mut self.occupied).remove(&oid);
        self.next = self.next.min(oid.saturating_sub(1));
    }
    pub fn delete_key(&mut self, path: &str) -> Result<(), String> {
        let Some(id) = self.registry.open(path)? else { return Ok(()); };
        if id == self.registry.root { return Err("Cannot remove the mounted registry root".into()); }
        let mut pending = vec![id];
        let mut keys = std::collections::HashSet::new();
        let mut values = Vec::new();
        while let Some(id) = pending.pop() {
            if !keys.insert(id) { return Err("registry key cycle".into()); }
            let key = self.registry.key(id)?;
            pending.extend_from_slice(&key.children);
            values.extend(key.values.iter().map(|e| e.oid));
        }
        for &oid in &keys { self.erase(oid); }
        for oid in values { self.erase(oid); }
        self.registry.remove_keys(&keys);
        Ok(())
    }
    /// Native Config assignment and directory SaveState update registry indexes
    /// without adding title-word postings. RegistryRoot.SetValue does add them.
    pub fn set_host_property(
        &mut self,
        parent: u32,
        name: &str,
        kind: &str,
        value: Option<&str>,
    ) -> Result<(), String> {
        if let Some(bits) = value.filter(|s| {
            parent != self.registry.root && kind == "REG_DWORD" && s.parse::<u32>().is_ok()
        }) {
            // Directory.SaveState stores the low 32 bits, including negative
            // script integers. Do not change the root counters' range checks.
            self.set_native(parent, name, kind, bits)?;
        } else {
            self.set(parent, name, kind, value)?;
        }
        if let Some(entry) = self.registry.query(parent, name)? {
            self.unindexed_titles.insert(entry.oid);
            // Some native configurations retain several active records for a
            // host property. QueryValue takes the first, but startup property
            // enumeration can take the last. Keep their values consistent so
            // both servers reopen the setting that was actually saved.
            let saved = self
                .records
                .get(&entry.oid)
                .ok_or("saved host setting absent")?
                .clone();
            let duplicates = self
                .records
                .iter()
                .filter_map(|(&oid, r)| {
                    (oid != entry.oid
                        && r.area == 621
                        && r.integer(3) == Some(parent)
                        && r.string(1).is_some_and(|s| {
                            crate::db::decode(s).to_lowercase() == name.to_lowercase()
                        }))
                    .then_some(oid)
                })
                .collect::<Vec<_>>();
            for oid in duplicates {
                let record = Arc::make_mut(&mut self.records).get_mut(&oid).unwrap();
                let before = record.fields.clone();
                let fields = Arc::make_mut(&mut record.fields);
                fields.retain(|f| !matches!(f.id, 4 | 5));
                fields.extend(
                    saved
                        .fields
                        .iter()
                        .filter(|f| matches!(f.id, 4 | 5))
                        .cloned(),
                );
                canonicalize(record);
                if record.fields != before {
                    self.changes.insert(oid, record.clone());
                    self.unindexed_titles.insert(oid);
                }
            }
        }
        Ok(())
    }
    pub fn commit(self) -> Result<String, String> {
        if self.changes.is_empty() && self.deleted.is_empty() {
            return Ok(self.revision());
        }
        let _mutation = crate::execution::lock(&MUTATIONS)?;
        let _publication = crate::execution::Publication::enter()?;
        let started = std::time::Instant::now();
        let _lock = volume_lock(&self.path)?;
        recover_locked(&self.path)?;
        let actual = read_image(&self.path)?;
        if actual.as_slice() != self.before.as_slice() {
            return Err("Настройки изменились. Откройте форму заново.".into());
        }
        let changes = self.changes.values().cloned().collect::<Vec<_>>();
        let deletions = self.deleted.into_iter().collect::<Vec<_>>();
        let mut index = MainKey::from_image(self.before.clone())?;
        let candidate = if u16at(&self.before, 5) == 0x612 {
            settings::legacy(
                &mut index,
                &self.before,
                &changes,
                &deletions,
                &self.unindexed_titles,
            )?
        } else {
            index_delta::candidate_from_image(
                &self.path,
                &changes,
                &deletions,
                self.before.clone(),
            )?
        };
        let candidate = Arc::new(candidate);
        let mut verify = MainKey::from_image(candidate.clone())?;
        for r in &changes {
            let oid = r.integer(1024).ok_or("registry OID absent")?;
            let e = verify.lookup(oid)?.ok_or("saved setting absent")?;
            let saved = verify.record(e)?;
            if saved.area != r.area || saved.fields != r.fields {
                return Err("saved registry verification failed".into());
            }
            let key = text_key(r.string(1).ok_or("setting name absent")?);
            if !verify
                .text_candidates(r.area, 1, |s| s == key)?
                .contains(&oid)
            {
                return Err("saved registry name index mismatch".into());
            }
        }
        for (oid, _) in &deletions {
            if verify.lookup(*oid)?.is_some() {
                return Err("deleted registry value remains indexed".into());
            }
        }
        let revision = format!("{:08x}", crc32fast::hash(&candidate));
        publish_checked(&self.path, self.before, candidate, started)?;
        Ok(revision)
    }
}
