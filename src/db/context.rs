//! A mount table per KS DataBase. Remove detaches a mount, never deletes a file.
#[path = "context_cache.rs"]
mod context_cache;
#[path = "context_pages.rs"]
mod context_pages;
#[path = "context_preview.rs"]
mod context_preview;
#[path = "context_links.rs"]
mod context_links;
#[path = "context_text.rs"]
mod context_text;
#[path = "context_cursor.rs"]
mod context_cursor;
#[path = "context_freetext.rs"]
mod context_freetext;
use super::{fields::Record, schema::Schema, Db4Engine, RecordLookup, VirtualDir};
use crate::ks::{
    database::{DatabaseHost, Volume},
    runtime::OpenError,
};
use context_cache::ClockCache;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ops::Deref,
    path::PathBuf,
};
#[derive(Default)]
struct Timings {
    schema: Cell<(u64, u128)>,
    record: Cell<(u64, u128)>,
    query: Cell<(u64, u128)>,
}
struct Measure<'a> {
    counter: &'a Cell<(u64, u128)>,
    start: std::time::Instant,
}
impl<'a> Measure<'a> {
    fn new(counter: &'a Cell<(u64, u128)>) -> Self {
        Self {
            counter,
            start: std::time::Instant::now(),
        }
    }
}
impl Drop for Measure<'_> {
    fn drop(&mut self) {
        let (n, t) = self.counter.get();
        self.counter
            .set((n + 1, t + self.start.elapsed().as_micros()));
    }
}
struct Mount {
    writable: bool,
    operational: std::sync::Arc<std::sync::atomic::AtomicBool>,
    volume: Volume,
    key: String,
    schema: std::sync::Arc<Schema>,
    lease: Option<std::sync::Weak<crate::ks::database::VolumeLease>>,
}
impl Mount {
    fn descriptor(&self) -> crate::ks::database::SharedMount {
        crate::ks::database::SharedMount {
            volume: self.volume.clone(),
            key: self.key.clone(),
            writable: self.writable,
            operational: self.operational.clone(),
            schema: self.schema.clone(),
            lease: self.lease.clone(),
        }
    }
    fn from_descriptor(m: &crate::ks::database::SharedMount) -> Self {
        Self {
            volume: m.volume.clone(),
            key: m.key.clone(),
            writable: m.writable,
            operational: m.operational.clone(),
            schema: m.schema.clone(),
            lease: m.lease.clone(),
        }
    }
}
fn conflict_text<'a>(
    scope: u32,
    conflict: &super::schema::MergeConflict,
    mounts: impl IntoIterator<Item = &'a Mount>,
) -> String {
    let definitions = mounts
        .into_iter()
        .filter_map(|mount| {
            let field = mount
                .schema
                .areas
                .get(&conflict.area)?
                .fields
                .get(&conflict.incoming.id)?;
            Some(format!(
                "{}: name={:?}, type={}, ref={}",
                mount.key, field.name, field.kind, field.reference
            ))
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!("DataBase({scope}) schema conflict: {conflict}; definitions in volume order: [{definitions}]")
}
#[derive(Clone, Default)]
struct QueryRows {
    ids: Vec<u32>,
    join: crate::ks::host::JoinState,
}

pub struct Contexts<E> {
    writable: std::collections::BTreeSet<String>,
    user_administration: bool,
    write_epoch: Cell<u64>,
    volume_signatures: Cell<u64>,
    volume_metadata: Cell<u64>,
    last_metadata_probe: Cell<Option<std::time::Instant>>,
    last_external_probe: Cell<Option<std::time::Instant>>,
    engine: E,
    extra: Db4Engine,
    root: PathBuf,
    scopes: BTreeMap<u32, Vec<Mount>>,
    shared_scopes: BTreeMap<u32, (crate::ks::database::ScopeHandle, u64)>,
    counters: BTreeMap<u32, crate::ks::database::MountCounters>,
    // Per-scope target positions in a DataBase.Lock batch. Each lookup still
    // checks the current mount generation and revalidates the canonical path.
    write_batches: RefCell<BTreeMap<u32, BTreeMap<u16, (u32, usize)>>>,
    next_mount: u32,
    trace: bool,
    record_mounts: RefCell<ClockCache<(u32, u32), Option<u32>>>,
    timings: Timings,
    schemas: RefCell<BTreeMap<u32, std::sync::Arc<Schema>>>,
    queries: RefCell<BTreeMap<(u32, String), QueryRows>>,
    sql_links: RefCell<context_links::LinkCache>,
    object_pages: RefCell<BTreeMap<(u32, String), crate::ks::database::ObjectCursor>>,
    records: RefCell<RecordCache>,
    fulltext: RefCell<BTreeMap<(u32, String), super::free_text::ResultData>>,
    word_statistics: RefCell<BTreeMap<(u32, String), u64>>,
    area_terms: RefCell<context_freetext::TermCache>,
}
#[derive(Default)]
struct RecordCache {
    items: ClockCache<(u32, u32), (Record, u16)>,
    metadata: BTreeMap<(u32, u32), (super::fields::RecordMetadata, u32)>,
    metadata_bytes: usize,
}
impl RecordCache {
    fn insert_metadata(
        &mut self,
        key: (u32, u32),
        data: &super::fields::RecordMetadata,
        mount: u32,
    ) {
        let size = 128 + data.name.as_ref().map_or(0, Vec::len);
        // Admission bound, not a document limit. Retain earlier entries when
        // full: repeated visits through cycles should not flush the hot set.
        if self.metadata_bytes + size <= 32 * 1024 * 1024 && !self.metadata.contains_key(&key) {
            self.metadata_bytes += size;
            self.metadata.insert(key, (data.clone(), mount));
        }
    }
    fn insert(&mut self, key: (u32, u32), (record, version): &(Record, u16)) {
        use super::fields::Value;
        let size = 128
            + record
                .fields
                .iter()
                .map(|f| {
                    std::mem::size_of::<super::fields::Field>()
                        + match &f.value {
                            Value::String(v) | Value::Text(v) => v.len(),
                            Value::Binary { data, file, .. } => {
                                data.len()
                                    + file
                                        .as_ref()
                                        .map_or(0, |f| f.name.len() + f.source.len() + 4)
                            }
                            Value::TextWithMetadata { data, metadata } => {
                                data.len() + metadata.len()
                            }
                            _ => 0,
                        }
                })
                .sum::<usize>();
        if size > 256 * 1024 || self.items.contains_key(&key) {
            return;
        }
        self.items
            .insert(key, (record.clone(), *version), size + 2, 64 * 1024 * 1024, 65536);
    }
}
impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    pub fn new(engine: E, dir: &VirtualDir) -> Result<Self, String> {
        let root = engine
            .volumes
            .first()
            .and_then(|v| v.path.parent())
            .ok_or("data root missing")?
            .to_owned();
        let mut c = Self {
            // The native /users catalog has no BaseN/RedactN entries. Its
            // UserBase is opened explicitly in a separate database scope.
            // Runtime still gates writes on an authenticated users POST.
            user_administration: dir.path.trim_matches('/') == "users",
            writable: if matches!(dir.path.trim_matches('/'), "99" | "20a") {
                dir.bases
                    .iter()
                    .enumerate()
                    .filter(
                        |(i, _)| match dir.properties.get(&format!("Redact{}", i + 1)) {
                            Some(super::ConfigValue::Integer(n)) => *n != 0,
                            Some(super::ConfigValue::Text(s)) => s == "1",
                            _ => false,
                        },
                    )
                    .map(|(_, s)| super::volume_key(s))
                    // The primary MappedTo volume has no RedactN entry.
                    // Kodweb opens it for updates (Volume.readOnly == false),
                    // including the administrator's KS/KOD import. Request and
                    // area permissions still gate writes in the runtime.
                    .chain(std::iter::once(super::volume_key(&dir.mapped_to)))
                    .collect()
            } else {
                Default::default()
            },
            write_epoch: Cell::new(super::writer::epoch()),
            volume_signatures: Cell::new(0),
            volume_metadata: Cell::new(0),
            last_metadata_probe: Cell::new(None),
            last_external_probe: Cell::new(None),
            engine,
            extra: Db4Engine::default(),
            root,
            scopes: BTreeMap::from([(0, vec![])]),
            shared_scopes: BTreeMap::new(),
            write_batches: Default::default(),
            counters: BTreeMap::from([(0, crate::ks::database::MountCounters { opened: 1, removed: 0 })]),
            next_mount: 1,
            trace: std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1"),
            record_mounts: RefCell::new(ClockCache::default()),
            timings: Timings::default(),
            schemas: RefCell::new(BTreeMap::new()),
            queries: RefCell::new(BTreeMap::new()),
            sql_links: RefCell::new(context_links::LinkCache::default()),
            object_pages: RefCell::new(BTreeMap::new()),
            fulltext: RefCell::new(BTreeMap::new()),
            word_statistics: RefCell::new(BTreeMap::new()),
            area_terms: RefCell::new(ClockCache::default()),
            records: RefCell::new(RecordCache::default()),
        };
        // BaseN volumes are opened by the application's AddBases, not by discovery.
        // Application.DataBase and this.Base share this execution database.
        // The Web registry is read independently; config.db4 is not an app mount.
        let key = dir.mapped_to.as_str();
        let v = c
            .engine
            .volume_id(key)?
            .ok_or("initial database volume missing")?;
        let schema = Schema::read(&c.engine.volumes[v].path)?;
        let mut volume = super::volume::metadata(&c.engine.volumes[v].path, c.next_mount, 1, schema.signed)?;
        volume.open_for_update = !volume.stats.file_read_only;
        c.scopes.get_mut(&0).unwrap().push(Mount {
            lease: None,
            operational: Default::default(),
            writable: c.writable.contains(&super::volume_key(key)),
            volume,
            key: key.into(),
            schema: schema.into(),
        });
        c.next_mount += 1;
        Ok(c)
    }
    fn mount_file(
        &mut self,
        scope: u32,
        path: &str,
        flags: &[bool],
        catalog_only: bool,
    ) -> Result<Volume, OpenError> {
        self.mounts(scope).map_err(OpenError::Unsupported)?;
        if self.trace {
            eprintln!("KS DataBase({scope}).Open: {path}, flags={flags:?}");
        }
        if self.mounts(scope).unwrap().len() >= 256 {
            return Err(OpenError::Unsupported("DataBase mount limit".into()));
        }
        let resolved = super::script_volume_path(&self.root, path);
        std::fs::metadata(&resolved).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => OpenError::Api(672, format!("File not found: {path}")),
            _ => OpenError::Io(format!("DataBase({scope}).Open {path}: {e}")),
        })?;
        let (schema, key) = self
            .extra
            .mount_readonly(&self.root, path)
            .map_err(OpenError::Unsupported)?;
        let serial = self.counters.get(&scope).map_or(0, |c| c.opened)
            .checked_add(1).ok_or_else(|| OpenError::Unsupported("Volume serial overflow".into()))?;
        let mut volume = super::volume::metadata(&resolved, self.next_mount, serial, schema.signed)
            .map_err(OpenError::Unsupported)?;
        volume.open_for_update = !catalog_only && flags.first() == Some(&true)
            && !volume.stats.file_read_only;
        if self.mounts(scope).map_err(OpenError::Unsupported)?.iter().any(|m| m.key == key) {
            return Err(OpenError::Api(953, "Том уже подключен".into()));
        }
        // A second database can hold the same file. Its operational-update
        // flag follows the physical volume while any mount still holds it.
        let operational = self.scopes.values().flatten().find(|m| m.volume.name == volume.name)
            .map(|m|m.operational.clone()).unwrap_or_default();
        self.attach(
            scope,
            Mount {
                // The operup argument identifies a mount, not a DB40 header
                // property. It must never confer write permission.
                operational: operational.clone(),
                writable: !catalog_only
                    && (self.writable.contains(&super::volume_key(&key))
                        || scope != 0
                            && (self.user_administration || !self.writable.is_empty())
                            && flags.first() == Some(&true)),
                volume: volume.clone(),
                lease: None,
                key,
                schema,
            },
        )?;
        if flags.get(1) == Some(&true) {
            operational.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.counters.entry(scope).or_default().opened = serial;
        self.next_mount += 1;
        self.publish_scope(scope).map_err(OpenError::Unsupported)?;
        Ok(volume)
    }
    fn attach(&mut self, scope: u32, mount: Mount) -> Result<(), OpenError> {
        // The implementation checks the aggregate during Open; its exception path
        // removes a rejected mount and rebuilds the old schema.
        let first = self.mounts(scope).map_err(OpenError::Unsupported)?.is_empty();
        if first { self.check_mount_budget(scope).map_err(OpenError::Unsupported)?; }
        let schema = if first && !mount.schema.signed {
            mount.schema.clone()
        } else {
        let mut schema = self.schema(scope).map_err(OpenError::Unsupported)?;
        if let Err(conflict) = schema.merge_native(&mount.schema) {
            let message = conflict_text(
                scope,
                &conflict,
                self.mounts(scope)
                    .unwrap()
                    .iter()
                    .chain(std::iter::once(&mount)),
            );
            if self.trace {
                eprintln!("KS DataBase({scope}).Open rejected: {message}");
            }
            return Err(OpenError::Schema(message));
        }
        std::sync::Arc::new(schema)
        };
        self.scopes.get_mut(&scope).unwrap().push(mount);
        self.schemas.borrow_mut().insert(scope, schema);
        self.queries.borrow_mut().retain(|(s, _), _| *s != scope);
        self.sql_links.borrow_mut().remove_scope(scope);
        self.object_pages
            .borrow_mut()
            .retain(|(s, _), _| *s != scope);
        self.fulltext.borrow_mut().retain(|(s, _), _| *s != scope);
        self.word_statistics
            .borrow_mut()
            .retain(|(s, _), _| *s != scope);
        self.area_terms.borrow_mut().retain(|(s, _, _), _| *s != scope);
        *self.records.borrow_mut() = RecordCache::default();
        self.record_mounts
            .borrow_mut()
            .retain(|(s, _), _| *s != scope);
        Ok(())
    }
    fn mounts(&self, scope: u32) -> Result<&Vec<Mount>, String> {
        self.scopes
            .get(&scope)
            .ok_or_else(|| "unknown DataBase identity".into())
    }
    fn publish_scope(&mut self, scope: u32) -> Result<(), String> {
        if scope == 0 { return Ok(()); }
        let mounts = self.mounts(scope)?.iter().map(Mount::descriptor).collect();
        let (shared, seen) = self.shared_scopes.get_mut(&scope).ok_or("DataBase shared identity missing")?;
        let mut shared = shared.lock().map_err(|_| "DataBase mount table poisoned")?;
        shared.counters = self.counters.get(&scope).copied().unwrap_or_default();
        shared.mounts = mounts;
        shared.revision = shared.revision.checked_add(1).ok_or("DataBase revision overflow")?;
        *seen = shared.revision;
        Ok(())
    }
    // A script may reopen the same file in a fresh DataBase for each row.
    // The last VolumeLease detaches it in the transferable mount table.
    // Retire the stale local mirror even when KS never touches that DB again.
    // Keep the scope ID and counters: a retained handle can be used later.
    fn retire_detached(&mut self, skip: u32) -> Result<(), String> {
        let mut closed = vec![];
        for (&id, table) in &self.scopes {
            if id == skip || table.is_empty() { continue; }
            let Some((shared, seen)) = self.shared_scopes.get(&id) else { continue };
            // import_scope may already hold a different descriptor lock.
            let Ok(state) = shared.try_lock() else { continue };
            if state.revision != *seen && state.mounts.is_empty() {
                closed.push((id, state.counters, state.revision));
            }
        }
        for (id, counters, revision) in closed {
            self.scopes.insert(id, Vec::new());
            self.counters.insert(id, counters);
            self.shared_scopes.get_mut(&id).unwrap().1 = revision;
            self.write_batches.get_mut().remove(&id);
            self.next_mount = self.next_mount.checked_add(1).ok_or("Volume revision overflow")?;
            self.clear_scope_cache(id);
        }
        Ok(())
    }
    fn check_mount_budget(&mut self, scope: u32) -> Result<(), String> {
        // Only mounted databases own local readers. Empty handles are
        // inexpensive and are collected at the request boundary.
        if self.scopes.len() < 128 { return Ok(()); }
        let occupied = |this: &Self| this.scopes.iter()
            .filter(|(id, mounts)| **id != scope && !mounts.is_empty()).count();
        if occupied(self) >= 128 {
            self.retire_detached(scope)?;
            if occupied(self) >= 128 { return Err("DataBase mounted context limit".into()); }
        }
        Ok(())
    }
    fn clear_scope_cache(&mut self, scope: u32) {
        self.schemas.borrow_mut().remove(&scope);
        self.sql_links.borrow_mut().remove_scope(scope);
        self.record_mounts.borrow_mut().retain(|(s, _), _| *s != scope);
        self.queries.borrow_mut().retain(|(s, _), _| *s != scope);
        self.object_pages.borrow_mut().retain(|(s, _), _| *s != scope);
        self.fulltext.borrow_mut().retain(|(s, _), _| *s != scope);
        self.word_statistics.borrow_mut().retain(|(s, _), _| *s != scope);
        self.area_terms.borrow_mut().retain(|(s, _, _), _| *s != scope);
        *self.records.borrow_mut() = RecordCache::default();
    }
    fn record(&self, scope: u32, oid: u32) -> Result<Option<(Record, &Schema)>, String> {
        Ok(self.record_mount(scope, oid)?.map(|(r, m)| (r, m.schema.as_ref())))
    }
    fn record_mount(&self, scope: u32, oid: u32) -> Result<Option<(Record, &Mount)>, String> {
        Ok(self.versioned_record(scope, oid)?.map(|((r, _), m)| (r, m)))
    }
    fn versioned_record(&self, scope: u32, oid: u32) -> Result<Option<((Record, u16), &Mount)>, String> {
        self.refresh_writes();
        let _measure = Measure::new(&self.timings.record);
        // Write generations and mount changes invalidate both caches. Large
        // bodies are excluded; this context's full-record budget is 64 MiB.
        if let Some(cached) = self.record_mounts.borrow_mut().get(&(scope, oid)).copied() {
            let Some(id) = cached else { return Ok(None) };
            let mount = self
                .mounts(scope)?
                .iter()
                .find(|m| m.volume.id == id)
                .ok_or("stale record mount cache")?;
            if let Some(record) = self.records.borrow_mut().items.get(&(scope, oid)) {
                return Ok(Some((record.clone(), mount)));
            }
            let record = match self.engine.lookup_versioned(oid, &mount.key)? {
                RecordLookup::Missing => self.extra.lookup_versioned(oid, &mount.key)?,
                other => other,
            };
            return match record {
                RecordLookup::Present(record) => {
                    self.records.borrow_mut().insert((scope, oid), &record);
                    Ok(Some((record, mount)))
                }
                _ => Err("selected record changed; restart using a stable snapshot".into()),
            };
        }
        // The implementation searches mounts from last to first.
        // The implementation stops at a deletion marker; it must not expose an older copy.
        // Schema merging deliberately keeps its separate forward traversal.
        for m in self.mounts(scope)?.iter().rev() {
            let r = match self.engine.lookup_versioned(oid, &m.key)? {
                RecordLookup::Missing => self.extra.lookup_versioned(oid, &m.key)?,
                other => other,
            };
            match r {
                RecordLookup::Present(r) => {
                    self.cache_record_mount(scope, oid, Some(m.volume.id));
                    self.records.borrow_mut().insert((scope, oid), &r);
                    return Ok(Some((r, m)));
                }
                RecordLookup::Deleted => {
                    self.cache_record_mount(scope, oid, None);
                    return Ok(None);
                }
                RecordLookup::Missing => {}
            }
        }
        self.cache_record_mount(scope, oid, None);
        Ok(None)
    }
    /// Traverse each mount once and read its winning attributes while that
    /// reader is open. Do not cycle all mounts for every small batch: doing so
    /// evicts readers and amplifies page reads under simultaneous searches.
    fn visit_attributes(
        &self, scope: u32, ids: &[u32],
        mut visit: impl FnMut(u32, super::fields::ScalarRecord, &Mount) -> Result<(), String>,
    ) -> Result<(), String> {
        self.refresh_writes();
        let mut pending = ids.iter().copied().collect::<std::collections::BTreeSet<_>>();
        for mount in self.mounts(scope)?.iter().rev() {
            if pending.is_empty() { break; }
            let ids = pending.iter().copied().collect::<Vec<_>>();
            let mut accept = |oid, record| {
                pending.remove(&oid);
                if let Some(record) = record { visit(oid, record, mount)?; }
                Ok(())
            };
            if self.engine.visit_attributes(&mount.key, &ids, &mut accept)?.is_none() {
                self.extra.visit_attributes(&mount.key, &ids, &mut accept)?
                    .ok_or("mounted volume missing from indexed readers")?;
            }
        }
        Ok(())
    }
    fn attributes(&self, scope: u32, oid: u32) -> Result<Option<super::fields::ScalarRecord>, String> {
        self.refresh_writes();
        let selected = self.record_mounts.borrow_mut().get(&(scope, oid)).copied();
        if selected == Some(None) { return Ok(None); }
        if let Some((record, _)) = self.records.borrow_mut().items.get(&(scope, oid)) {
            return Ok(Some(super::fields::ScalarRecord(record.clone())));
        }
        for mount in self.mounts(scope)?.iter().rev() {
            if selected.is_some_and(|id| id != Some(mount.volume.id)) { continue; }
            let record = match self.engine.lookup_attributes(oid, &mount.key)? {
                RecordLookup::Missing => self.extra.lookup_attributes(oid, &mount.key)?,
                other => other,
            };
            match record {
                RecordLookup::Present(record) => {
                    self.cache_record_mount(scope, oid, Some(mount.volume.id));
                    return Ok(Some(record));
                }
                RecordLookup::Deleted => {
                    self.cache_record_mount(scope, oid, None);
                    return Ok(None);
                }
                RecordLookup::Missing => {}
            }
        }
        if selected.is_some() { return Err("selected record changed; restart using a stable snapshot".into()); }
        self.cache_record_mount(scope, oid, None);
        Ok(None)
    }
    fn cache_record_mount(&self, scope: u32, oid: u32, mount: Option<u32>) {
        let mut cache = self.record_mounts.borrow_mut();
        if let Some(selected) = cache.get_mut(&(scope, oid)) {
            *selected = mount;
        } else {
            cache.insert((scope, oid), mount, 1, 100_000, 100_000);
        }
    }
    fn metadata_mount(
        &self,
        scope: u32,
        oid: u32,
    ) -> Result<Option<(super::fields::RecordMetadata, &Mount)>, String> {
        self.refresh_writes();
        if let Some((metadata, id)) = self.records.borrow().metadata.get(&(scope, oid)) {
            let mount = self
                .mounts(scope)?
                .iter()
                .find(|m| m.volume.id == *id)
                .ok_or("stale metadata mount cache")?;
            return Ok(Some((metadata.clone(), mount)));
        }
        let selected = self.record_mounts.borrow_mut().get(&(scope, oid)).copied();
        if selected == Some(None) {
            return Ok(None);
        }
        let lookup = |mount: &Mount| match self.engine.lookup_metadata(oid, &mount.key)? {
            RecordLookup::Missing => self.extra.lookup_metadata(oid, &mount.key),
            other => Ok(other),
        };
        if let Some(Some(id)) = selected {
            let mount = self
                .mounts(scope)?
                .iter()
                .find(|m| m.volume.id == id)
                .ok_or("stale record mount cache")?;
            if let Some((record, _)) = self.records.borrow_mut().items.get(&(scope, oid)) {
                return Ok(Some((record.into(), mount)));
            }
            return match lookup(mount)? {
                RecordLookup::Present(metadata) => {
                    self.records.borrow_mut().insert_metadata(
                        (scope, oid),
                        &metadata,
                        mount.volume.id,
                    );
                    Ok(Some((metadata, mount)))
                }
                _ => Err("selected record changed; restart using a stable snapshot".into()),
            };
        }
        // The same overlay and tombstone rules as a full record read.
        for mount in self.mounts(scope)?.iter().rev() {
            match lookup(mount)? {
                RecordLookup::Present(metadata) => {
                    self.cache_record_mount(scope, oid, Some(mount.volume.id));
                    self.records.borrow_mut().insert_metadata(
                        (scope, oid),
                        &metadata,
                        mount.volume.id,
                    );
                    return Ok(Some((metadata, mount)));
                }
                RecordLookup::Deleted => {
                    self.cache_record_mount(scope, oid, None);
                    return Ok(None);
                }
                RecordLookup::Missing => {}
            }
        }
        self.cache_record_mount(scope, oid, None);
        Ok(None)
    }
    fn refresh_writes(&self) {
        let current = super::writer::epoch();
        let now = std::time::Instant::now();
        let metadata_due = self.last_metadata_probe.get().is_none_or(|last| {
            now.duration_since(last) >= std::time::Duration::from_millis(250)
        });
        let metadata_changed = if metadata_due {
            let mut metadata = 0xcbf29ce484222325u64;
            for (scope, mounts) in &self.scopes {
                for mount in mounts {
                    let path = super::script_volume_path(&self.root, &mount.key);
                    let marker = crate::file_identity::path_metadata_signature(&path).unwrap_or(0);
                    metadata ^= marker
                        .wrapping_add((*scope as u64).rotate_left(17))
                        .wrapping_add((mount.volume.id as u64).rotate_left(31));
                    metadata = metadata.wrapping_mul(0x100000001b3);
                }
            }
            self.last_metadata_probe.set(Some(now));
            self.volume_metadata.replace(metadata) != metadata
        } else {
            false
        };
        let due = self.last_external_probe.get().is_none_or(|last| {
            now.duration_since(last) >= std::time::Duration::from_millis(500)
        });
        let external_changed = if metadata_changed || due {
            let mut signature = 0xcbf29ce484222325u64;
            for (scope, mounts) in &self.scopes {
                for mount in mounts {
                    let path = super::script_volume_path(&self.root, &mount.key);
                    let marker = crate::file_identity::path_signature(&path).unwrap_or(0);
                    signature ^= marker
                        .wrapping_add((*scope as u64).rotate_left(17))
                        .wrapping_add((mount.volume.id as u64).rotate_left(31));
                    signature = signature.wrapping_mul(0x100000001b3);
                }
            }
            self.last_external_probe.set(Some(now));
            self.volume_signatures.replace(signature) != signature
        } else {
            false
        };
        if self.write_epoch.replace(current) != current || external_changed {
            self.record_mounts.borrow_mut().clear();
            *self.records.borrow_mut() = RecordCache::default();
            self.queries.borrow_mut().clear();
            *self.sql_links.borrow_mut() = context_links::LinkCache::default();
            self.object_pages.borrow_mut().clear();
            self.fulltext.borrow_mut().clear();
            self.word_statistics.borrow_mut().clear();
            self.area_terms.borrow_mut().clear();
        }
    }
    fn write_path(&self, scope: u32, area: u16) -> Result<PathBuf, String> {
        let mounts = self.mounts(scope)?;
        let mut batches = self.write_batches.borrow_mut();
        let mut batch = batches.get_mut(&scope);
        let cached = batch.as_ref().and_then(|areas| areas.get(&area))
            .filter(|(generation, _)| *generation == self.next_mount);
        let mount = if let Some(mount) = cached.and_then(|(_, i)| mounts.get(*i)) {
            mount
        } else {
            let i = mounts.iter().rposition(|m| m.writable && m.schema.areas.contains_key(&area))
                .ok_or("Нет доступного для записи тома DB4 для этой области")?;
            if let Some(areas) = batch.take() {
                areas.insert(area, (self.next_mount, i));
            }
            &mounts[i]
        };
        drop(batches);
        let path = super::script_volume_path(&self.root, &mount.key);
        let canonical = path.canonicalize().map_err(|e| e.to_string())?;
        if !canonical.starts_with(self.root.canonicalize().map_err(|e| e.to_string())?) {
            return Err("DB4 write outside data root".into());
        }
        Ok(path)
    }
    fn import_kod_record(&mut self, scope: u32, volume: u32, record: &Record) -> Result<(), String> {
        let catalog = self.shared_schema(scope)?;
        let mount = self
            .mounts(scope)?
            .iter()
            .find(|m| m.volume.id == volume)
            .ok_or("KOD target volume is not mounted")?;
        if !mount.writable {
            return Err("Выбранный том доступен только для чтения".into());
        }
        super::writer::kod::check_schema(record, &mount.schema, Some(&catalog))?;
        let path = super::script_volume_path(&self.root, &mount.key);
        if !path
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(self.root.canonicalize().map_err(|e| e.to_string())?)
        {
            return Err("DB4 write outside data root".into());
        }
        super::writer::kod::import_by_oid(&path, record)?;
        self.refresh_writes();
        Ok(())
    }
}
impl<E: Deref<Target = Db4Engine>> DatabaseHost for Contexts<E> {
    fn catalog_mounts(&self) -> Option<crate::ks::database::CatalogMounts> {
        let base = self.scopes.get(&0)?;
        // A script that replaced the primary MappedTo requires its own host.
        if base.first()?.volume.id != 1 { return None; }
        Some(crate::ks::database::CatalogMounts {
            root: self.root.clone(),
            mounts: base.iter().map(Mount::descriptor).collect(),
            counters: *self.counters.get(&0)?,
            next_mount: self.next_mount,
            schema: self.schemas.borrow().get(&0).cloned(),
        })
    }
    fn restore_catalog(&mut self, catalog: &crate::ks::database::CatalogMounts) -> Result<(), String> {
        let [initial] = self.mounts(0)?.as_slice() else {
            return Err("Catalog requires a fresh database context".into());
        };
        if self.root != catalog.root || catalog.mounts.first().is_none_or(|m|
            m.key != initial.key || m.volume.name != initial.volume.name || m.writable != initial.writable)
        {
            return Err("Catalog belongs to a different primary volume".into());
        }
        // Check the real paths again, including the data-root boundary. Keep
        // the original case on Unix. The normalized lookup key is not a path.
        let mut seen = std::collections::HashSet::new();
        for mount in catalog.mounts.iter().skip(1) {
            crate::execution::check()?;
            let path = super::script_volume_path(&self.root, &mount.volume.name);
            self.extra.register(&self.root, &path, &mut seen)?;
            if self.extra.volume_id(&mount.key)?.is_none() ||
                (mount.writable && !self.writable.contains(&super::volume_key(&mount.key)))
            {
                return Err("Catalog mount or write permission changed".into());
            }
        }
        self.scopes.insert(0, catalog.mounts.iter().map(Mount::from_descriptor).collect());
        self.counters.insert(0, catalog.counters);
        self.next_mount = catalog.next_mount;
        if let Some(schema) = &catalog.schema {
            self.schemas.get_mut().insert(0, schema.clone());
        }
        Ok(())
    }
    fn export_scope(&self, scope: u32) -> Option<crate::ks::database::ScopeHandle> {
        self.shared_scopes.get(&scope).map(|(s, _)| s.clone())
    }
    fn import_scope(&mut self, shared: &crate::ks::database::ScopeHandle) -> Result<(), String> {
        let descriptor = shared.lock().map_err(|_| "DataBase mount table poisoned")?;
        if descriptor.root != self.root || descriptor.id == 0 {
            return Err("Shared DataBase belongs to a different data root".into());
        }
        let scope = descriptor.id;
        if self.shared_scopes.get(&scope).is_some_and(|(old, seen)|
            std::sync::Arc::ptr_eq(old, shared) && *seen == descriptor.revision) { return Ok(()); }
        if !self.scopes.contains_key(&scope) && self.scopes.len() >= 65_536 {
            return Err("DataBase handle limit".into());
        }
        if !descriptor.mounts.is_empty() && self.scopes.get(&scope).is_none_or(Vec::is_empty) {
            self.check_mount_budget(scope)?;
        }
        let mut mounts = Vec::with_capacity(descriptor.mounts.len());
        for m in &descriptor.mounts {
            // The key is case-folded for lookup. Use the actual path when
            // reopening a secondary database on a case-sensitive filesystem.
            let (_, key) = self.extra.mount_readonly(&self.root, &m.volume.name)?;
            if key != m.key {
                return Err("Shared DataBase mount changed".into());
            }
            mounts.push(Mount::from_descriptor(m));
            self.next_mount = self.next_mount.max(m.volume.id.checked_add(1).ok_or("Volume identity overflow")?);
        }
        self.counters.insert(scope, descriptor.counters);
        self.scopes.insert(scope, mounts);
        self.shared_scopes.insert(scope, (shared.clone(), descriptor.revision));
        self.next_mount = self.next_mount.checked_add(1).ok_or("Volume revision overflow")?;
        self.clear_scope_cache(scope);
        Ok(())
    }
    fn reverse_link_closure(&self, scope: u32, oid: u32, cascade: bool, all: bool) -> Result<Option<Vec<u32>>, String> {
        if !super::writer::report::active() { return Ok(None); }
        self.preview_closure(scope, oid, cascade, all).map(Some)
    }
    fn kod_target_path(&self, scope: u32, volume: u32) -> Result<PathBuf, String> {
        let mount = self.mounts(scope)?.iter().find(|m| m.volume.id == volume).ok_or("KOD target volume is not mounted")?;
        if !mount.writable { return Err("Выбранный том доступен только для чтения".into()); }
        let path = super::script_volume_path(&self.root, &mount.key).canonicalize().map_err(|e| e.to_string())?;
        if !path.starts_with(self.root.canonicalize().map_err(|e| e.to_string())?) { return Err("DB4 write outside data root".into()); }
        Ok(path)
    }
    fn volume_schema(&self, scope: u32, volume: u32) -> Result<Schema, String> {
        self.shared_volume_schema(scope, volume).map(|schema| (*schema).clone())
    }
    fn shared_volume_schema(&self, scope: u32, volume: u32) -> Result<std::sync::Arc<Schema>, String> {
        self.mounts(scope)?
            .iter()
            .find(|m| m.volume.id == volume)
            .map(|m| m.schema.clone())
            .ok_or_else(|| "Volume is detached".into())
    }
    fn write_volume(&self, scope: u32, area: u16) -> Result<Volume, String> {
        // A detached snapshot's Lock() chooses the first writable matching
        // mount. This differs from the overlay used for editing stored records.
        self.mounts(scope)?.iter().find(|m| m.writable && m.schema.areas.contains_key(&area))
            .map(|m| m.volume.clone()).ok_or_else(|| "Нет доступного для записи тома DB4 для этой области".into())
    }
    fn import_case_document(&mut self, scope: u32, volume: u32, record: &Record) -> Result<(), String> {
        self.import_kod_record(scope, volume, record)
    }
    fn volume_writable(&self, scope: u32, volume: u32) -> Result<bool, String> {
        Ok(self
            .mounts(scope)?
            .iter()
            .any(|m| m.volume.id == volume && m.writable))
    }
    fn test_indexes(&self, scope: u32, volume: u32) -> Result<Vec<(u16, u16)>, String> {
        let mount = self.mounts(scope)?.iter().find(|m| m.volume.id == volume)
            .ok_or("Volume is detached")?;
        super::writer::test_indexes(&super::script_volume_path(&self.root, &mount.key))
    }
    fn reindex(&mut self, scope: u32, volume: u32) -> Result<(), String> {
        self.reindex_with_progress(scope, volume, &mut |_, _, _| {})
    }
    fn reindex_with_progress(
        &mut self,
        scope: u32,
        volume: u32,
        progress: &mut dyn FnMut(u32, u64, u64),
    ) -> Result<(), String> {
        let mount = self.mounts(scope)?.iter().find(|m| m.volume.id == volume)
            .ok_or("Volume is detached")?;
        if !mount.writable { return Err("Cannot reindex a read-only volume".into()); }
        super::writer::reindex_with_progress(
            &super::script_volume_path(&self.root, &mount.key),
            progress,
        )
    }
    fn reindex_path(&mut self, scope: u32, path: &str) -> Result<(), String> {
        let needle = path.replace('\\', "/").to_ascii_lowercase();
        let id = self.mounts(scope)?.iter().find(|m| {
            let name = m.volume.name.replace('\\', "/").to_ascii_lowercase();
            needle == name || needle.ends_with(&format!("/{name}")) ||
                std::path::Path::new(&name).file_name().is_some_and(|f| needle.ends_with(&format!("/{}", f.to_string_lossy().to_ascii_lowercase())))
        }).map(|m| m.volume.id).ok_or("DataBase.Reindex volume is not mounted")?;
        self.reindex(scope, id)
    }
    fn object_cursor(
        &self,
        scope: u32,
        sql: &str,
    ) -> Result<Option<crate::ks::database::ObjectCursor>, String> {
        self.object_cursor_impl(scope, sql)
    }
    fn select_indexed(
        &self,
        scope: u32,
        sql: &str,
    ) -> Result<Option<crate::ks::host::QueryData>, String> {
        use crate::ks::host::{Column, ColumnValues, QueryData};
        // Numeric DB4 indexes retain the original digits. Unlike text indexes,
        // no case folding destroys the projected value. Preserve every row and
        // stable OID tie order; only avoid loading unrelated document streams.
        // A multi-area SELECT needs the join planner in select_data().
        let Ok(mut q) = crate::ks::sql::parse(sql) else { return Ok(None); };
        let [Column::Field(name)] = q.projection.0.as_slice() else {
            return Ok(None);
        };
        if q.order.len() != 1 || q.order[0].0 != *name || q.predicate.has_subquery() {
            return Ok(None);
        }
        let schema = self.shared_schema(scope)?;
        let Some(area) = schema.area(&q.area) else {
            return Ok(None);
        };
        let Some(field) = area
            .fields
            .values()
            .find(|f| f.name == *name && f.kind == 3)
        else {
            return Ok(None);
        };
        if self
            .mounts(scope)?
            .iter()
            .filter_map(|m| m.schema.areas.get(&area.id))
            .any(|a| {
                a.fields
                    .get(&field.id)
                    .is_some_and(|f| f.kind != 3 || f.flags & 1 == 0)
            })
        {
            return Ok(None);
        }
        let projection_profile = std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1")
            .then(std::time::Instant::now);
        let projection_elapsed = || projection_profile.map_or(0, |start| start.elapsed().as_micros());
        let descending = q.order[0].1;
        q.order.clear();
        let ids = self.query_select(scope, &q)?;
        let filtered_us = projection_elapsed();
        let mut groups = BTreeMap::<u32, (std::collections::BTreeSet<u32>, &Mount)>::new();
        let mut pending = ids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        for mount in self.mounts(scope)?.iter().rev() {
            if pending.is_empty() {
                break;
            }
            let wanted = pending.iter().copied().collect::<Vec<_>>();
            let entries = match self.engine.lookup_entries(&mount.key, &wanted)? {
                Some(e) => e,
                None => self
                    .extra
                    .lookup_entries(&mount.key, &wanted)?
                    .ok_or("projection mount missing")?,
            };
            for entry in entries {
                pending.remove(&entry.oid);
                if entry.block != u32::MAX {
                    groups
                        .entry(mount.volume.id)
                        .or_insert_with(|| (Default::default(), mount))
                        .0
                        .insert(entry.oid);
                }
            }
        }
        let grouped_us = projection_elapsed();
        let mut values = BTreeMap::<u32, Vec<String>>::new();
        for (_, (oids, mount)) in groups {
            if !mount
                .schema
                .areas
                .get(&area.id)
                .is_some_and(|a| a.fields.contains_key(&field.id))
            {
                continue;
            }
            let indexed = match self.engine.indexed_strings(&mount.key, area.id, field.id, &oids)? {
                Some(values) => values,
                None => self.extra.indexed_strings(&mount.key, area.id, field.id, &oids)?
                    .ok_or("projection mount missing")?,
            };
            for (oid, raw) in indexed {
                let data = if raw.len() > 1 {
                    // Index order differs from repeated field storage order.
                    self.read(scope, oid)?
                        .ok_or("numeric projection document missing")?
                        .fields
                        .iter()
                        .filter(|f| f.id == field.id && f.wire_type == 3)
                        .filter_map(|f| match &f.value {
                            super::fields::Value::String(b) => Some(super::decode(b)),
                            _ => None,
                        })
                        .collect()
                } else {
                    raw.iter().map(|b| super::decode(b)).collect()
                };
                values.insert(oid, data);
            }
        }
        let projected_us = projection_elapsed();
        // The generic ORDER BY groups numeric values before malformed text.
        // Fall back for such legacy data instead of mixing numeric and lexical
        // comparisons in a non-transitive comparator.
        // Parse each key once. Looking up both OIDs in a BTreeMap and parsing
        // their strings in every comparison dominated large ORDER BY queries.
        // Stable sorting preserves source order for equal numeric keys; absent
        // fields stay last in either direction. Cells retain their exact text.
        let mut keyed = Vec::with_capacity(ids.len());
        for (position, oid) in ids.into_iter().enumerate() {
            if position % 1024 == 0 { crate::execution::check()?; }
            let key = match values.get(&oid).and_then(|v| v.first()) {
                Some(value) => match crate::ks::sql::numeric_sort_key(value) {
                    Some(key) => Some(key),
                    None => return Ok(None),
                },
                None => None,
            };
            keyed.push((oid, key));
        }
        keyed.sort_by(|(_, a), (_, b)| {
            match (a, b) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, _) => std::cmp::Ordering::Greater,
                (_, None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => {
                    let c = a.cmp(b);
                    if descending {
                        c.reverse()
                    } else {
                        c
                    }
                }
            }
        });
        let ids: Vec<_> = keyed.into_iter().map(|(oid, _)| oid).collect();
        let sorted_us = projection_elapsed();
        let cells = ids
            .iter()
            .map(|id| vec![ColumnValues::Strings(values.remove(id).unwrap_or_default())])
            .collect();
        if projection_profile.is_some() {
            eprintln!("SQL numeric projection: area={}, attr={}, rows={}, filter_us={filtered_us}, locate_us={}, project_us={}, sort_us={}, cells_us={}", area.id, field.id, ids.len(), grouped_us-filtered_us, projected_us-grouped_us, sorted_us-projected_us, projection_elapsed()-sorted_us);
        }
        Ok(Some(QueryData {
            area: Some(area.id),
            oids: ids,
            cells,
            ..Default::default()
        }))
    }
    fn reserve_document(&mut self, scope: u32, area: u16) -> Result<u32, String> {
        let path = self.write_path(scope, area)?;
        loop {
            crate::execution::check().map_err(|e| e.to_string())?;
            let oid = super::writer::reserve(&path)?;
            // Older mounted volumes can still contain objects from the same
            // range. Never allocate over their visible records.
            if self.read(scope, oid)?.is_none() { return Ok(oid); }
        }
    }
    fn write_document(
        &mut self,
        scope: u32,
        record: &Record,
        expected: Option<&Record>,
    ) -> Result<(), String> {
        let oid = record.integer(1024).ok_or("Document identity missing")?;
        self.refresh_writes();
        if self.read(scope, oid)?.as_ref() != expected {
            return Err("Документ уже изменён. Откройте актуальную редакцию.".into());
        }
        // DeleteObject stages an area-0 record over a read-only source. Area 0
        // exists in several writable volumes; retain the source area's routing
        // so that the following Delete writes its marker to the matching volume.
        let target_area = if record.area == 0 {
            expected.map_or(0, |original| original.area)
        } else {
            record.area
        };
        let path = self.write_path(scope, target_area)?;
        let in_target = self
            .record_mount(scope, oid)?
            .is_some_and(|(_, mount)| super::script_volume_path(&self.root, &mount.key) == path);
        super::writer::commit(&path, record, if in_target { expected } else { None })
            .map_err(|e| if e.contains("(os error ") {
                format!("DB40 write {}: {e}", path.file_name().unwrap_or_default().to_string_lossy())
            } else { e })?;
        self.refresh_writes();
        Ok(())
    }
    fn delete_document(
        &mut self,
        scope: u32,
        oid: u32,
        hole: bool,
        expected: &Record,
    ) -> Result<(), String> {
        self.refresh_writes();
        if self.read(scope, oid)?.as_ref() != Some(expected) {
            return Err("Документ уже изменён. Откройте актуальную редакцию.".into());
        }
        let (_, mount) = self
            .record_mount(scope, oid)?
            .ok_or("Document already deleted")?;
        let path = if mount.writable {
            super::script_volume_path(&self.root, &mount.key)
        } else if hole {
            self.write_path(scope, expected.area)?
        } else {
            return Err("Document volume is read-only; a deletion marker is required".into());
        };
        if !path
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(self.root.canonicalize().map_err(|e| e.to_string())?)
        {
            return Err("DB4 deletion outside data root".into());
        }
        super::writer::delete(
            &path,
            oid,
            hole,
            if mount.writable { Some(expected) } else { None },
        )?;
        self.refresh_writes();
        Ok(())
    }
    fn delete_document_from_volume(
        &mut self,
        scope: u32,
        oid: u32,
        hole: bool,
        volume: u32,
    ) -> Result<(), crate::ks::database::DeleteError> {
        use crate::ks::database::DeleteError;
        self.refresh_writes();
        let mount = self
            .mounts(scope)?
            .iter()
            .find(|m| m.volume.id == volume)
            .ok_or_else(|| DeleteError::Failed("Volume is not attached to this DataBase".into()))?;
        let path = super::script_volume_path(&self.root, &mount.key);
        if !path
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(self.root.canonicalize().map_err(|e| e.to_string())?)
        {
            return Err(DeleteError::Failed("DB4 deletion outside data root".into()));
        }
        // The KS helper probes every mount, including read-only archives. An
        // absent OID is different from an OID found in a read-only volume.
        let mut index = super::mainkey::MainKey::open(&path)?;
        let entry = index
            .lookup_including_deleted(oid)?
            .ok_or(DeleteError::Missing)?;
        if !mount.writable {
            return Err(DeleteError::ReadOnly);
        }
        let expected = if entry.block == u32::MAX {
            None
        } else {
            Some(index.record(entry)?)
        };
        drop(index);
        super::writer::delete(&path, oid, hole, expected.as_ref())?;
        self.refresh_writes();
        Ok(())
    }
    fn set_write_batch(&mut self, scope: u32, enabled: bool) -> Result<(), String> {
        self.mounts(scope)?;
        // Unlike buffered DB4 writers, our commit publishes the record and
        // its indexes together. Never defer those durability guarantees.
        if enabled {
            self.write_batches.get_mut().entry(scope).or_default();
        } else {
            self.write_batches.get_mut().remove(&scope);
        }
        Ok(())
    }
    fn end_write_batches(&mut self) {
        self.write_batches.get_mut().clear();
    }
    fn finish_profile(&self) {
        let schema = self.timings.schema.replace((0, 0));
        let record = self.timings.record.replace((0, 0));
        let query = self.timings.query.replace((0, 0));
        if std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1")
            && schema.0 + record.0 + query.0 > 0
        {
            eprintln!(
                "DB profile (inclusive): schema={} / {} us, record={} / {} us, query={} / {} us",
                schema.0, schema.1, record.0, record.1, query.0, query.1
            );
        }
    }
    fn retain_scopes(&mut self, live: &std::collections::BTreeSet<u32>) {
        let keep = |scope: &u32| *scope == 0 || live.contains(scope);
        let before = self.scopes.len();
        self.scopes.retain(|scope, _| keep(scope));
        self.counters.retain(|scope, _| keep(scope));
        self.write_batches.get_mut().retain(|scope, _| keep(scope));
        self.shared_scopes.retain(|scope, _| keep(scope));
        if before == self.scopes.len() {
            return;
        }
        self.schemas.borrow_mut().retain(|scope, _| keep(scope));
        self.record_mounts
            .borrow_mut()
            .retain(|(scope, _), _| keep(scope));
        self.queries
            .borrow_mut()
            .retain(|(scope, _), _| keep(scope));
        self.object_pages
            .borrow_mut()
            .retain(|(scope, _), _| keep(scope));
        self.fulltext
            .borrow_mut()
            .retain(|(scope, _), _| keep(scope));
        self.word_statistics
            .borrow_mut()
            .retain(|(scope, _), _| keep(scope));
        self.area_terms.borrow_mut().retain(|(scope, _, _), _| keep(scope));
        let mut records = self.records.borrow_mut();
        if records.items.keys().any(|(scope, _)| !keep(scope))
            || records.metadata.keys().any(|(scope, _)| !keep(scope))
        {
            *records = RecordCache::default();
        }
    }
    fn create(&mut self) -> Result<u32, String> {
        if self.scopes.len() >= 65_536 {
            return Err("DataBase handle limit".into());
        }
        if self.scopes.len() % 32 == 0 {
            self.retire_detached(0)?;
        }
        // IDs are process-wide: a retained JDBC handle must never resolve to
        // an unrelated mount table created by another executor.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        // Checked CAS preserves the no-wrap rule on Rust 1.89 as well as
        // newer toolchains, without the deprecated fetch_update name.
        let mut id = NEXT.load(std::sync::atomic::Ordering::Relaxed);
        loop {
            let next = id.checked_add(1).ok_or("DataBase identity exhausted")?;
            match NEXT.compare_exchange_weak(id, next,
                std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed) {
                Ok(_) => break,
                Err(current) => id = current,
            }
        }
        self.scopes.insert(id, vec![]);
        self.shared_scopes.insert(id, (std::sync::Arc::new(std::sync::Mutex::new(
            crate::ks::database::SharedScope { id, root: self.root.clone(), revision: 0, counters: Default::default(), mounts: vec![] }
        )), 0));
        Ok(id)
    }
    fn open_catalog(&mut self, path: &str) -> Result<Option<u32>, String> {
        // Only a configured primary script volume is needed to resolve a
        // directory's own URL forms. Its data volumes belong to its runtime.
        let Some(dir) = self.engine.virtual_dirs.iter().find(|d| d.path == path) else {
            return Ok(None);
        };
        let key = dir.mapped_to.clone();
        if !key.to_ascii_lowercase().ends_with(".dbs") || self.engine.volume_id(&key)?.is_none() {
            return Ok(None);
        }
        let scope = self.create()?;
        if let Err(e) = self.mount_file(scope, &key, &[false], true) {
            self.scopes.remove(&scope);
            self.shared_scopes.remove(&scope);
            return Err(match e {
                OpenError::Schema(s) | OpenError::Io(s) | OpenError::Unsupported(s) | OpenError::Api(_, s) => s,
            });
        }
        Ok(Some(scope))
    }
    fn open(&mut self, scope: u32, path: &str, flags: &[bool]) -> Result<Volume, OpenError> {
        self.mount_file(scope, path, flags, false)
    }
    fn open_script(&mut self, scope:u32, path:&str, flags:&[bool]) -> Result<Volume, OpenError> {
        let mut volume = self.open(scope, path, flags)?;
        if let Some((scope_handle, _)) = self.shared_scopes.get(&scope) {
            let lease = std::sync::Arc::new(crate::ks::database::VolumeLease {
                id: volume.id, scope: std::sync::Arc::downgrade(scope_handle),
            });
            let mount = self.scopes.get_mut(&scope).unwrap().iter_mut().find(|m|m.volume.id==volume.id).unwrap();
            mount.lease = Some(std::sync::Arc::downgrade(&lease));
            volume.lease = Some(lease);
            self.publish_scope(scope).map_err(OpenError::Unsupported)?;
        }
        Ok(volume)
    }
    fn create_from_template(
        &mut self,
        scope: u32,
        path: &str,
        template_scope: u32,
        template: u32,
    ) -> Result<Volume, OpenError> {
        let relative = std::path::Path::new(path);
        if relative.is_absolute()
            || path.starts_with('\\')
            || path.starts_with('/')
            || path.contains(':')
            || relative.components().any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(OpenError::Api(672, format!("DataBase.Create outside data root: {path}")));
        }
        let source = self
            .mounts(template_scope)
            .map_err(OpenError::Unsupported)?
            .iter()
            .find(|mount| mount.volume.id == template)
            .map(|mount| mount.volume.name.clone())
            .ok_or_else(|| OpenError::Api(672, "DataBase.Create template is not mounted".into()))?;
        let destination = super::script_volume_path(&self.root, path);
        if destination.exists() {
            return Err(OpenError::Api(673, format!("File already exists: {path}")));
        }
        let parent = destination
            .parent()
            .ok_or_else(|| OpenError::Io(format!("DataBase.Create invalid path: {path}")))?;
        std::fs::create_dir_all(parent)
            .map_err(|e| OpenError::Io(format!("DataBase.Create {path}: {e}")))?;
        let temporary = destination.with_extension(format!(
            "db4.codex-create-{}-{}",
            std::process::id(),
            self.next_mount
        ));
        std::fs::copy(&source, &temporary)
            .map_err(|e| OpenError::Io(format!("DataBase.Create {path}: {e}")))?;
        if let Err(error) = std::fs::rename(&temporary, &destination) {
            let _ = std::fs::remove_file(&temporary);
            return Err(OpenError::Io(format!("DataBase.Create {path}: {error}")));
        }
        match self.open_script(scope, path, &[true]) {
            Ok(volume) => Ok(volume),
            Err(error) => {
                let _ = std::fs::remove_file(&destination);
                Err(error)
            }
        }
    }
    fn remove(&mut self, scope: u32, volume: Option<u32>) -> Result<(), String> {
        let mounts = self
            .scopes
            .get_mut(&scope)
            .ok_or("unknown DataBase identity")?;
        let counters = self.counters.entry(scope).or_default();
        counters.removed = counters.removed.wrapping_add(1);
        let Some(volume) = volume else {
            // A repeated Remove changes the visible generation, not the schema.
            return self.publish_scope(scope);
        };
        let i = mounts
            .iter()
            .position(|m| m.volume.id == volume)
            .ok_or("Volume is not attached to this DataBase")?;
        if self.trace {
            eprintln!("KS DataBase({scope}).Remove: {}", mounts[i].volume.name);
        }
        mounts.remove(i);
        self.schemas.borrow_mut().remove(&scope);
        self.queries.borrow_mut().retain(|(s, _), _| *s != scope);
        self.object_pages
            .borrow_mut()
            .retain(|(s, _), _| *s != scope);
        self.fulltext.borrow_mut().retain(|(s, _), _| *s != scope);
        self.word_statistics
            .borrow_mut()
            .retain(|(s, _), _| *s != scope);
        self.area_terms.borrow_mut().retain(|(s, _, _), _| *s != scope);
        *self.records.borrow_mut() = RecordCache::default();
        self.next_mount += 1;
        self.record_mounts
            .borrow_mut()
            .retain(|(s, _), _| *s != scope);
        self.publish_scope(scope)?;
        Ok(())
    }
    fn volumes(&self, scope: u32) -> Result<Vec<Volume>, String> {
        Ok(self
            .mounts(scope)?
            .iter()
            .map(|m| { let mut v=m.volume.clone(); v.lease=m.lease.as_ref().and_then(std::sync::Weak::upgrade); v })
            .collect())
    }
    fn schema(&self, scope: u32) -> Result<Schema, String> {
        Ok((*self.shared_schema(scope)?).clone())
    }
    fn shared_schema(&self, scope: u32) -> Result<std::sync::Arc<Schema>, String> {
        let _measure = Measure::new(&self.timings.schema);
        if let Some(s) = self.schemas.borrow().get(&scope) {
            return Ok(s.clone());
        }
        let mut schema = Schema::default();
        let mounts = self.mounts(scope)?;
        for (i, m) in mounts.iter().enumerate() {
            schema
                .merge_native(&m.schema)
                .map_err(|conflict| conflict_text(scope, &conflict, &mounts[..=i]))?;
        }
        let schema = std::sync::Arc::new(schema);
        self.schemas.borrow_mut().insert(scope, schema.clone());
        Ok(schema)
    }
    fn read_versioned(&self, scope: u32, oid: u32) -> Result<Option<(Record, Option<u16>)>, String> {
        Ok(self.versioned_record(scope, oid)?.map(|((r, version), _)| (r, Some(version))))
    }
    fn read(&self, scope: u32, oid: u32) -> Result<Option<Record>, String> {
        Ok(self.record(scope, oid)?.map(|(r, _)| r))
    }
    fn encoded_record(&self, scope: u32, oid: u32, expected: &Record)
        -> Result<Option<Vec<u8>>, String> {
        // Resolve overlay precedence and tombstones exactly as on a read.
        // Never copy frames from another mount, revision or pending edit.
        let Some((current, mount)) = self.record_mount(scope, oid)? else { return Ok(None); };
        if &current != expected || current.integer(1024) != Some(oid) { return Ok(None); }
        let bytes = match self.engine.record_payload(oid, &mount.key)? {
            Some(payload) => payload,
            None => match self.extra.record_payload(oid, &mount.key)? {
                Some(payload) => payload,
                None => return Ok(None),
            }
        };
        let checked = super::fields::parse_record(&bytes).map_err(|e| e.to_string())?;
        Ok((checked == current).then_some(bytes))
    }
    fn read_projection(&self, scope: u32, oid: u32, fields: &[Option<(u16, u16)>]) -> Result<Option<Record>, String> {
        if fields.iter().flatten().any(|(_, kind)| matches!(kind, 4 | 8 | 14)) {
            return self.read(scope, oid);
        }
        // A scalar SQL cursor does not need RTF/binary bodies or a cloned
        // full-record LRU entry for every row of a one-pass scan. This path
        // preserves the ordinary mount/tombstone and write-generation checks.
        self.attributes(scope, oid).map(|record| record.map(|record| record.0))
    }
    fn prepare_cursor(&self, scope: u32, oids: &[u32]) -> Result<(), String> {
        self.refresh_writes();
        // Resolve mount precedence in a batch. A long SQL result otherwise
        // evicts the mount cache and probes every volume for each next row.
        // Cache only locations; ordinary reads still check write generations.
        let mut pending = oids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        for mount in self.mounts(scope)?.iter().rev() {
            if pending.is_empty() {
                break;
            }
            let ids = pending.iter().copied().collect::<Vec<_>>();
            let entries = match self.engine.lookup_entries(&mount.key, &ids)? {
                Some(entries) => entries,
                None => self
                    .extra
                    .lookup_entries(&mount.key, &ids)?
                    .ok_or("mounted volume missing from cursor readers")?,
            };
            for entry in entries {
                pending.remove(&entry.oid);
                self.cache_record_mount(
                    scope,
                    entry.oid,
                    (entry.block != u32::MAX).then_some(mount.volume.id),
                );
            }
        }
        for oid in pending {
            self.cache_record_mount(scope, oid, None);
        }
        Ok(())
    }
    fn metadata(
        &self,
        scope: u32,
        oid: u32,
    ) -> Result<Option<super::fields::RecordMetadata>, String> {
        Ok(self
            .metadata_mount(scope, oid)?
            .map(|(metadata, _)| metadata))
    }
    fn named(&self, scope: u32, name: &str) -> Result<Option<Record>, String> {
        let name = name.trim_start_matches('/').to_lowercase();
        for m in self.mounts(scope)?.iter().rev() {
            for area in [900, 901, 1010] {
                if !m
                    .schema
                    .areas
                    .get(&area)
                    .is_some_and(|a| a.fields.get(&1).is_some_and(|f| f.kind == 2))
                {
                    continue;
                }
                let predicate = crate::ks::sql::BoundPredicate::Text {
                    attribute: 1,
                    kind: 2,
                    pattern: crate::ks::sql::Matcher::Exact(crate::ks::sql::ExactText::new(&name)),
                    folded: name.clone(),
                    like: false,
                };
                let dir = VirtualDir {
                    mapped_to: m.key.clone(),
                    ..Default::default()
                };
                let mut ids = self.engine.query_indexed(&dir, area, &predicate)?;
                ids.extend(self.extra.query_indexed(&dir, area, &predicate)?);
                ids.sort_unstable();
                ids.dedup();
                for oid in ids {
                    if let Some((r, _)) = self.record(scope, oid)? {
                        if r.area == area
                            && r.string(1)
                                .map(super::decode)
                                .is_some_and(|s| s.eq_ignore_ascii_case(&name))
                        {
                            return Ok(Some(r));
                        }
                    }
                }
            }
        }
        Ok(None)
    }
    fn volume_stats(&self, volume: &Volume) -> Result<crate::ks::database::VolumeStats, String> {
        super::volume::current(volume)
    }
    fn database_version(&self, scope: u32) -> Result<u32, String> {
        let mounts = self.mounts(scope)?;
        let counters = self.counters.get(&scope).copied().unwrap_or_default();
        // Each active MainKey contributes its own counter plus this generation.
        let generation = counters.opened.wrapping_add(counters.removed);
        mounts.iter().try_fold(0u32, |sum, m| {
            let revision = self.volume_stats(&m.volume)?.version;
            Ok(sum.wrapping_add(generation).wrapping_add(u32::from(revision)))
        })
    }
    fn in_oper_update(&self, scope: u32, oid: u32) -> Result<bool, String> {
        // A document also present in a regular volume is not exclusive to
        // operational updates. A tombstone still has an entry in MainKey.
        self.refresh_writes();
        for mount in self.mounts(scope)?.iter().filter(|m| !m.operational.load(std::sync::atomic::Ordering::Relaxed)) {
            let entry = match self.engine.lookup_metadata(oid, &mount.key)? {
                RecordLookup::Missing => self.extra.lookup_metadata(oid, &mount.key)?,
                other => other,
            };
            if !matches!(entry, RecordLookup::Missing) {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn document_volume(&self, scope: u32, oid: u32) -> Result<Volume, String> {
        self.metadata_mount(scope, oid)?
            .map(|(_, mount)| mount.volume.clone())
            .ok_or_else(|| format!("Document({oid}) absent from DataBase({scope})"))
    }
    fn document_revision(&self, scope: u32, oid: u32) -> Result<Option<u16>, String> {
        let Some((_, mount)) = self.metadata_mount(scope, oid)? else {
            return Ok(None);
        };
        match self.engine.record_revision(oid, &mount.key)? {
            Some(v) => Ok(Some(v)),
            None => self.extra.record_revision(oid, &mount.key),
        }
    }
    fn attribute(&self, scope: u32, oid: u32, name: &str) -> Result<u16, String> {
        let (r, _) = self
            .metadata_mount(scope, oid)?
            .ok_or("document absent from its DataBase")?;
        let s = self.shared_schema(scope)?;
        s.areas
            .get(&r.area)
            .and_then(|a| a.fields.values().find(|f| f.name == name))
            .map(|f| f.id)
            .ok_or_else(|| format!("unknown attribute {name}"))
    }
    fn fulltext_result(
        &self,
        scope: u32,
        sql: &str,
    ) -> Result<super::free_text::ResultData, String> {
        self.refresh_writes();
        let key = (scope, format!("{:?}", crate::ks::sql::parse(sql)?));
        Ok(self
            .fulltext
            .borrow()
            .get(&key)
            .cloned()
            .unwrap_or_default())
    }
    fn ordered_rows(
        &self,
        scope: u32,
        area: &super::schema::Area,
        order: &[(Option<u16>, bool)],
        records: Vec<(u32, Record)>,
    ) -> Result<Vec<u32>, String> {
        self.sort_records(scope, area, order, records, &BTreeMap::new(), false)
    }
    fn union_positions(
        &self,
        scope: u32,
        members: &BTreeMap<u32, &super::schema::Area>,
        field: Option<&str>,
        descending: bool,
    ) -> Result<Vec<u32>, String> {
        use super::sort_key::Key;
        use crate::ks::sql::MAX_INDEX_CANDIDATES;

        // Resolve the sort field against each participating schema. Different
        // areas can use different attribute numbers for the same name. Process
        // aliases of one area together when selecting its sort/index strategy.
        let mut sources = BTreeMap::new();
        for (&id, &area) in members {
            sources.entry(area.id).or_insert_with(|| (area, Vec::new())).1.push(id);
        }
        let mut positions = Vec::with_capacity(members.len());
        for (area, ids) in sources.into_values() {
            crate::execution::check()?;
            if ids.len() > MAX_INDEX_CANDIDATES - positions.len() {
                return Err("SQL sort position limit".into());
            }
            let definition = match field {
                Some(name) => area.fields.values().find(|f| f.name == name),
                None => area.fields.get(&1),
            };
            let Some(def) = definition else {
                positions.extend(ids.into_iter().map(|oid| (oid, Key::Missing)));
                continue;
            };
            let mut live = Vec::with_capacity(ids.len());
            for batch in ids.chunks(1024) {
                crate::execution::check()?;
                self.prepare_cursor(scope, batch)?;
                for &oid in batch {
                    let mut record = self.attributes(scope, oid)?
                        .ok_or_else(|| crate::ks::host::api_error(603, ""))?.0;
                    if record.area != area.id {
                        return Err(format!("SQL result area mismatch for OID {oid}"));
                    }
                    record.fields = record.fields.iter()
                        .filter(|f| f.id == def.id && f.wire_type == def.kind)
                        .cloned().collect::<Vec<_>>().into();
                    live.push((oid, record));
                }
            }
            let order = [(Some(def.id), descending)];
            let part = self.sort_positions(scope, area, &order, live, &BTreeMap::new(), false)?;
            if part.len() > MAX_INDEX_CANDIDATES - positions.len() {
                return Err("SQL sort position limit".into());
            }
            for (id, mut keys) in part {
                positions.push((id, keys.pop().ok_or("SQL union key missing")?));
            }
        }
        // Each distinct leading value contributes a position, even if two
        // consecutive positions have the same OID. Equal keys retain OID order.
        positions.sort_unstable_by(|(a, ka), (b, kb)| {
            ka.compare(kb, descending).then_with(|| a.cmp(b))
        });
        Ok(positions.into_iter().map(|(id, _)| id).collect())
    }
    fn query(&self, scope: u32, sql: &str) -> Result<Vec<u32>, String> {
        self.refresh_writes();
        self.query_select(scope, &crate::ks::sql::parse(sql)?)
    }
    fn query_plan(
        &self, scope: u32, q: &crate::ks::sql::Select,
    ) -> Result<crate::ks::host::QueryData, String> {
        let rows = self.query_select_mode(scope, q, false)?;
        Ok(crate::ks::host::QueryData { oids: rows.ids, join: rows.join, ..Default::default() })
    }
    fn has_area_row(&self, scope: u32, area: u16, sql: &str) -> Result<bool, String> {
        self.refresh_writes();
        // Do not enumerate a large unfiltered join input just to decide
        // whether execute() opened a cursor. Release the index reader before
        // checking each candidate with the usual mount/tombstone precedence.
        let mut fallback = false;
        for mount in self.mounts(scope)?.iter().rev() {
            if !mount.schema.areas.contains_key(&area) { continue; }
            let prefix = if let Some(v) = self.engine.volume_id(&mount.key)? {
                self.engine.with_reader(v, |tree| tree.area_prefix(area))?
            } else if let Some(v) = self.extra.volume_id(&mount.key)? {
                self.extra.with_reader(v, |tree| tree.area_prefix(area))?
            } else { None };
            let Some((ids, more)) = prefix else { fallback = true; continue; };
            fallback |= more;
            for id in ids {
                if self.attributes(scope, id)?.is_some_and(|record| record.0.area == area) {
                    return Ok(true);
                }
            }
        }
        Ok(fallback && !self.query(scope, sql)?.is_empty())
    }
    fn select_list(&self,sql:&str,list:&crate::ks::host::BoundList)->Result<crate::ks::host::QueryData,String>{
        use crate::ks::sql::Predicate;
        self.refresh_writes();
        let mut q=crate::ks::sql::parse(sql)?;
        if !q.area.eq_ignore_ascii_case("KODEKS_DOCLIST"){return Err("A bound List requires KODEKS_DOCLIST".into());}
        if list.area == u16::MAX {
            // A heterogeneous List has no common attribute dictionary. Read
            // its actual members only; never treat an empty List as area 0.
            let mut data = crate::ks::host::QueryData { area: Some(list.area), ..Default::default() };
            let area = crate::ks::host::BoundList::mixed_area();
            let condition = q.predicate.bind(&area)?;
            if let Some(ids) = &list.ids {
                for &oid in ids.iter() {
                    crate::execution::check()?;
                    if let Some(record) = self.attributes(list.scope, oid)? {
                        if condition.matches_record(&area, oid, &record.0) { data.oids.push(oid); }
                    }
                }
            }
            return Ok(data);
        }
        let schema=self.shared_schema(list.scope)?;
        let area=schema.areas.get(&list.area).ok_or("Bound list area missing")?;
        q.area=area.name.clone();
        if let Some(ids) = &list.ids {
            if ids.is_empty() {
                return Ok(crate::ks::host::QueryData { area: Some(area.id), ..Default::default() });
            }
            q.predicate = Predicate::And(
                Box::new(Predicate::Set { field: "OID".into(), ids: ids.clone() }),
                Box::new(q.predicate),
            );
        }
        q.fields(area)?;
        let QueryRows { ids: oids, join } = self.query_select_mode(list.scope, &q, true)?;
        let cells = Vec::new();
        let key=(list.scope,format!("{q:?}"));
        let fulltext=self.fulltext.borrow().get(&key).cloned().unwrap_or_default();
        Ok(crate::ks::host::QueryData{area:Some(area.id),oids,cells,fulltext,join,..Default::default()})
    }
}
impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    fn indexed_query(
        &self,
        scope: u32,
        area: u16,
        predicate: &crate::ks::sql::BoundPredicate,
        name_order: Option<bool>,
    ) -> Result<Vec<u32>, String> {
        self.merge_indexed_query(scope, area, name_order, |mount| {
            match self.engine.indexed_volume(&mount.key, area, predicate)? {
                Some(ids) => Ok(ids),
                None => Ok(self.extra.indexed_volume(&mount.key, area, predicate)?.unwrap_or_default()),
            }
        })
    }
    // Hyperlinks are indexed globally in each volume. Resolve overlays
    // first, then apply the SELECT area's normal membership test.
    fn hyperlink_sources(
        &self, scope: u32, area: u16, target: u32, label: Option<&str>,
    ) -> Result<Vec<u32>, String> {
        self.merge_indexed_query(scope, area, None, |mount| {
            crate::execution::check()?;
            for db in [&*self.engine, &self.extra] {
                if let Some(v) = db.volume_id(&mount.key)? {
                    return db.with_reader(v, |reader| reader.hyperlink_sources(target, label));
                }
            }
            Err("hyperlink volume is not mounted".into())
        })
    }
    fn merge_indexed_query(
        &self, scope: u32, area: u16, name_order: Option<bool>,
        select: impl FnMut(&Mount) -> Result<Vec<u32>, String>,
    ) -> Result<Vec<u32>, String> {
        self.merge_indexed_query_visit(scope, area, name_order, select, |_, _| {})
    }
    fn merge_indexed_query_visit(
        &self, scope: u32, area: u16, name_order: Option<bool>,
        mut select: impl FnMut(&Mount) -> Result<Vec<u32>, String>,
        mut visit: impl FnMut(u32, u32),
    ) -> Result<Vec<u32>, String> {
        use std::collections::BTreeMap;
        let mut by_mount = BTreeMap::new();
        let mut pending = Vec::new();
        for mount in self.mounts(scope)? {
            let ids = select(mount)?;
            pending.extend_from_slice(&ids);
            by_mount.insert(mount.volume.id, ids);
        }
        pending.sort_unstable();
        pending.dedup();
        // Large result sets would evict the entire bounded mount cache before
        // the caller reads its first row. Resolve those records on demand.
        let cache_mounts = pending.len() <= 100_000;
        let mut live = Vec::new();
        let mut names = Vec::new();
        // Resolve the union in reverse mount order, including deletion markers.
        // A match from an old volume must not survive a newer nonmatching copy.
        for mount in self.mounts(scope)?.iter().rev() {
            if pending.is_empty() {
                break;
            }
            crate::execution::check()?;
            let entries = match self.engine.lookup_entries(&mount.key, &pending)? {
                Some(entries) => entries,
                None => self
                    .extra
                    .lookup_entries(&mount.key, &pending)?
                    .ok_or("mounted volume missing from indexed readers")?,
            };
            if entries.is_empty() {
                continue;
            }
            let hits = &by_mount[&mount.volume.id];
            let mut local = Vec::new();
            let mut h = 0;
            for entry in &entries {
                while h < hits.len() && hits[h] < entry.oid {
                    h += 1;
                }
                if entry.block != u32::MAX && hits.get(h) == Some(&entry.oid) {
                    visit(entry.oid, mount.volume.id);
                    live.push(entry.oid);
                    if name_order.is_some() {
                        local.push(entry.oid);
                    }
                    if cache_mounts {
                        self.cache_record_mount(scope, entry.oid, Some(mount.volume.id));
                    }
                }
            }
            // Both sequences are sorted. Remove every newer identity, not only
            // matching/live records: tombstones and nonmatches shadow old hits.
            let mut e = 0;
            pending.retain(|oid| {
                while e < entries.len() && entries[e].oid < *oid {
                    e += 1;
                }
                entries.get(e).is_none_or(|entry| entry.oid != *oid)
            });
            if !local.is_empty() {
                let path = super::script_volume_path(&self.root, &mount.key);
                names.extend(super::mainkey::MainKey::open(&path)?.name_sort_keys(
                    area,
                    &local,
                    name_order.unwrap(),
                )?);
            }
        }
        if let Some(descending) = name_order {
            names.sort_unstable_by(|(a, ak), (b, bk)| {
                let order = match (ak, bk) {
                    (None, None) => std::cmp::Ordering::Equal,
                    (None, _) => std::cmp::Ordering::Greater,
                    (_, None) => std::cmp::Ordering::Less,
                    (Some(a), Some(b)) => {
                        let cmp = a.cmp(b);
                        if descending {
                            cmp.reverse()
                        } else {
                            cmp
                        }
                    }
                };
                order.then_with(|| a.cmp(b))
            });
            return Ok(names.into_iter().map(|(oid, _)| oid).collect());
        }
        live.sort_unstable();
        Ok(live)
    }
    fn query_select(&self, scope: u32, q: &crate::ks::sql::Select) -> Result<Vec<u32>, String> {
        Ok(self.query_select_mode(scope, q, false)?.ids)
    }
    fn query_select_mode(
        &self, scope: u32, q: &crate::ks::sql::Select, bound_list: bool,
    ) -> Result<QueryRows, String> {
        self.refresh_writes();
        let key = (scope, if bound_list {format!("list:{q:?}")} else {format!("{q:?}")});
        if let Some(ids) = self.queries.borrow().get(&key) {
            return Ok(ids.clone());
        }
        let started = std::time::Instant::now();
        let mut join = crate::ks::host::JoinState::Regular;
        let result = self.query_select_uncached(scope, q, bound_list, &mut join);
        if started.elapsed().as_millis() >= 500
            && std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1")
        {
            eprintln!(
                "DB slow query: elapsed_ms={}, result={:?}, query={q:?}",
                started.elapsed().as_millis(),
                result.as_ref().map(Vec::len)
            );
        }
        let mut ids = result?;
        if !ids.is_empty() { join = crate::ks::host::JoinState::Regular; }
        if q.distinct && ids.len() > 1 {
            self.distinct_ids(scope, q, &mut ids)?;
        }
        let rows = QueryRows { ids, join };
        let mut cache = self.queries.borrow_mut();
        // Admission budget in compact u32 identities, not a result-row limit.
        // One full P-area list fits without rebuilding the sort on every page.
        if cache.len() < 512
            && cache.values().map(|r| r.ids.len()).sum::<usize>() + rows.ids.len()
                <= 64 * 1024 * 1024 / std::mem::size_of::<u32>()
        {
            cache.insert(key, rows.clone());
        }
        Ok(rows)
    }
    /// K5 DISTINCT selects one object for each scalar value of the first
    /// column. An object may occur at several positions of a multivalued
    /// ORDER BY index. Keep its positions, coalescing adjacent runs only.
    fn distinct_ids(
        &self,
        scope: u32,
        q: &crate::ks::sql::Select,
        ids: &mut Vec<u32>,
    ) -> Result<(), String> {
        use super::fields::Value;
        use crate::ks::host::Column;
        let schema = self.shared_schema(scope)?;
        let area = schema.area(&q.area).ok_or("SQL DISTINCT area missing")?;
        let columns = q.projection.resolve(area);
        let column = columns.0.first().ok_or("SQL DISTINCT column missing")?;
        // DISTINCT on a pseudo-column preserves the native order positions,
        // including nonconsecutive entries for the same object.
        if matches!(column, Column::Oid | Column::Object) {
            return Ok(());
        }
        let field = column.definition(area)
            .filter(|f| matches!(f.kind, 1 | 2 | 3 | 5 | 12 | 13))
            .ok_or("SQL DISTINCT requires a scalar column")?;
        if ids.len() > crate::ks::sql::MAX_SQL_ROWS {
            return Err("SQL DISTINCT row limit".into());
        }
        let mut representatives = std::collections::HashMap::new();
        let mut kept = 0;
        for i in 0..ids.len() {
            crate::execution::check()?;
            let oid = ids[i];
            // The one-key index skips adjacent occurrences after filtering.
            // A compound ordering has already advanced its source cursor,
            // so each remaining position of the representative is visible.
            if q.order.len() <= 1 && kept != 0 && ids[kept - 1] == oid {
                continue;
            }
            let record = self.attributes(scope, oid)?.ok_or("SQL DISTINCT record missing")?;
            let mut values = record.0.fields.iter()
                .filter(|f| f.id == field.id && f.wire_type == field.kind);
            let selected = if matches!(field.kind, 2 | 3 | 5) { values.next_back() } else { values.next() };
            // The column type is fixed. Keep NULL separate from an empty string.
            let key = match selected.map(|f| &f.value) {
                None => None,
                Some(Value::String(bytes)) => Some(bytes.clone()),
                Some(Value::Integer(n)) => Some(n.to_le_bytes().to_vec()),
                Some(Value::Date(d)) => Some(d.to_vec()),
                Some(Value::Timestamp(t)) => Some(t.to_vec()),
                Some(Value::Decimal(d)) => Some(d.to_vec()),
                _ => return Err("SQL DISTINCT column type mismatch".into()),
            };
            if *representatives.entry(key).or_insert(oid) == oid {
                ids[kept] = oid;
                kept += 1;
            }
        }
        ids.truncate(kept);
        Ok(())
    }
    fn sort_records(
        &self,
        scope: u32,
        area: &super::schema::Area,
        order: &[(Option<u16>, bool)],
        live: Vec<(u32, Record)>,
        ranks: &BTreeMap<u32, u32>,
        bound_list: bool,
    ) -> Result<Vec<u32>, String> {
        if order.is_empty() {
            return Ok(live.into_iter().map(|(id, _)| id).collect());
        }
        let mut sorted = self.sort_positions(scope, area, order, live, ranks, bound_list)?;
        sorted.sort_by(|(_, a), (_, b)| {
            for ((_, desc), (ak, bk)) in order.iter().zip(a.iter().zip(b)) {
                let c = ak.compare(bk, *desc);
                if !c.is_eq() { return c; }
            }
            std::cmp::Ordering::Equal
        });
        let mut ids: Vec<_> = sorted.into_iter().map(|(id, _)| id).collect();
        // A single-table cursor suppresses consecutive occurrences of the same
        // object, including occurrences under different sort keys. Repeats
        // separated by another object must retain their navigation positions.
        ids.dedup();
        Ok(ids)
    }
    fn sort_positions(
        &self,
        scope: u32,
        area: &super::schema::Area,
        order: &[(Option<u16>, bool)],
        live: Vec<(u32, Record)>,
        ranks: &BTreeMap<u32, u32>,
        bound_list: bool,
    ) -> Result<Vec<(u32, Vec<super::sort_key::Key>)>, String> {
        debug_assert!(!order.is_empty());
        // The implementation chooses an index walk per volume at 50 selected rows
        // (or at 10% density). Its link keys are big-endian; the small
        // in-memory sorter compares the stored little-endian link bytes.
        // MultiIndex merges those byte keys unchanged. Preserve this native
        // ordering, including mixed old/current volumes, without scanning
        // bodies or building an index for the entire database.
        let mut link_sort_keys = BTreeMap::new();
        if let Some((Some(attr), _)) = order.first() {
            if area.fields.get(attr).is_some_and(|f| f.kind == 5) {
                let mut groups = BTreeMap::<u32, (Vec<u32>, &Mount)>::new();
                for (oid, _) in &live {
                    if let Some((_, mount)) = self.record_mount(scope, *oid)? {
                        groups
                            .entry(mount.volume.id)
                            .or_insert_with(|| (Vec::new(), mount))
                            .0
                            .push(*oid);
                    }
                }
                for (_, (ids, mount)) in groups {
                    let indexed = mount
                        .schema
                        .areas
                        .get(&area.id)
                        .and_then(|a| a.fields.get(attr))
                        .is_some_and(|f| f.flags & 1 != 0);
                    let dense = if indexed && ids.len() <= 49 {
                        let mut tree = super::mainkey::MainKey::open(std::path::Path::new(
                            &mount.volume.name,
                        ))?;
                        tree.small_area(area.id, 499)?.is_some_and(|all| all.len() / 10 <= ids.len())
                    } else {
                        false
                    };
                    let indexed_order = indexed && (ids.len() > 49 || dense);
                    for oid in ids {
                        link_sort_keys.insert(oid, indexed_order);
                    }
                }
            }
        }
        use super::sort_key::Key;
        let key = |id: u32, value: Option<&super::fields::Value>, attr: Option<u16>| {
            let Some(attr) = attr else {
                return Key::Number(id);
            };
            if attr == u16::MAX {
                return Key::Number(ranks.get(&id).copied().unwrap_or(0));
            }
            use super::fields::Value as F;
            match value {
                Some(F::Integer(n)) => {
                    if order.first().is_some_and(|(first, _)| *first == Some(attr)) {
                        if let Some(indexed) = link_sort_keys.get(&id) {
                            return Key::Text(
                                if *indexed {
                                    n.to_be_bytes()
                                } else {
                                    n.to_le_bytes()
                                }
                                .to_vec(),
                            );
                        }
                    }
                    Key::Number(*n)
                }
                _ => Key::field(value, area.fields.get(&attr).is_some_and(|f| f.kind == 3), bound_list),
            }
        };
        // The leading index contributes one position per distinct value.
        // Later sort fields break ties, without multiplying the result.
        // Avoid a set and key copies on the common single-valued path.
        let mut sorted = Vec::with_capacity(live.len());
        for (id, r) in live {
            crate::execution::check()?;
            if sorted.len() >= crate::ks::sql::MAX_INDEX_CANDIDATES {
                return Err("SQL sort position limit".into());
            }
            let keys: Vec<_> = order.iter().map(|(attr, _)| {
                key(id, attr.and_then(|attr| r.fields.iter().find(|f| f.id == attr)).map(|f| &f.value), *attr)
            }).collect();
            let Some((Some(attr), _)) = order.first() else {
                sorted.push((id, keys));
                continue;
            };
            let mut fields = r.fields.iter().filter(|f| f.id == *attr);
            fields.next();
            if let Some(second) = fields.next() {
                let mut variants = std::collections::BTreeSet::from([keys[0].clone()]);
                for f in std::iter::once(second).chain(fields) {
                    variants.insert(key(id, Some(&f.value), Some(*attr)));
                }
                if variants.len() > crate::ks::sql::MAX_INDEX_CANDIDATES - sorted.len() {
                    return Err("SQL sort position limit".into());
                }
                for value in variants {
                    let mut variant = keys.clone();
                    variant[0] = value;
                    sorted.push((id, variant));
                }
            } else {
                sorted.push((id, keys));
            }
        }
        Ok(sorted)
    }
    fn subquery_driver(q: &crate::ks::sql::Select) -> crate::ks::sql::Select {
        use crate::ks::host::{Column, Projection};
        crate::ks::sql::Select {
            area: q.area.clone(),
            predicate: q.predicate.without_subqueries().without_context(),
            projection: Projection::new(vec![Column::Oid]),
            distinct: false,
            order: Vec::new(),
            order_kinds: Vec::new(),
        }
    }

    // Compare all values of a multivalued slot. Materialize just one set
    // of keys, then intersect with the other side in attribute-only batches.
    fn scalar_semijoin(
        &self, scope: u32, outer: (&[u32], &super::schema::Field),
        inner: (&[u32], &super::schema::Field),
    ) -> Result<crate::ks::sql::Predicate, String> {
        use crate::ks::{sql, sql_join::field_values};
        let mut keys = std::collections::BTreeSet::new();
        for batch in inner.0.chunks(4096) {
            crate::execution::check()?;
            self.visit_attributes(scope, batch, |_, record, _| {
                keys.extend(field_values(&record.0, inner.1)?);
                if keys.len() > sql::MAX_SQL_ROWS {
                    return Err("SQL subquery value limit".into());
                }
                Ok(())
            })?;
        }
        let mut matched = Vec::new();
        if !keys.is_empty() {
            for batch in outer.0.chunks(4096) {
                crate::execution::check()?;
                self.visit_attributes(scope, batch, |id, record, _| {
                    if field_values(&record.0, outer.1)?.iter().any(|v| keys.contains(v)) {
                        matched.push(id);
                        if matched.len() > sql::MAX_SQL_ROWS {
                            return Err("SQL subquery row limit".into());
                        }
                    }
                    Ok(())
                })?;
            }
        }
        Ok(sql::Predicate::oid_set("OID", &matched))
    }

    fn query_select_uncached(
        &self,
        scope: u32,
        q: &crate::ks::sql::Select,
        bound_list: bool,
        join: &mut crate::ks::host::JoinState,
    ) -> Result<Vec<u32>, String> {
        let _measure = Measure::new(&self.timings.query);
        if ["KODEKS_TRACE_SQL", "KODEKS_TRACE_SQL_REQUEST"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|v| v == "1"))
        {
            eprintln!(
                "DB query start: area={}, predicate={}",
                q.area,
                format!("{:?}", q.predicate)
                    .chars()
                    .take(1000)
                    .collect::<String>()
            );
        }
        let schema = self.shared_schema(scope)?;
        let area=schema.area(&q.area).ok_or_else(||format!("SQL area '{}' is absent from DataBase({scope}); mounted volumes: {}. Check the BaseN files and paths in config.db4",q.area,self.mounts(scope).unwrap().iter().map(|m|m.key.as_str()).collect::<Vec<_>>().join(", ")))?;
        q.fields(area)?;
        // A standalone FREETEXT has already resolved visibility and area.
        // The cursor can project fields lazily. Rank/OID ordering itself
        // does not need to fetch documents or construct scalar sort keys.
        if let crate::ks::sql::Predicate::FreeText(text, rules) = &q.predicate {
            if q.order.iter().all(|(name, _)| {
                name.eq_ignore_ascii_case("FREETEXT_RANK") || name.eq_ignore_ascii_case("OID")
            }) {
                let mut result = self.free_text_search(
                    scope, area.id, text, rules.as_deref(), None, &crate::ks::sql::BoundPredicate::All,
                )?;
                if result.ranks.len() > crate::ks::sql::MAX_SQL_ROWS {
                    return Err("SQL materialized row limit".into());
                }
                super::free_text::normalize(&mut result.ranks);
                let ids = context_freetext::ordered_ids(&result, &q.order);
                self.store_fulltext(scope, q, result);
                return Ok(ids);
            }
        }
        let driving_ids = if q.predicate.has_subquery() {
            let driving = Self::subquery_driver(q);
            if driving.predicate.bind(area)?.index_cost() <= 2 {
                match self.query_select(scope, &driving) {
                    Ok(ids) if ids.len() <= 4096 => Some(ids),
                    Ok(_) => None,
                    Err(e) if e.contains("limit") => None,
                    Err(e) => return Err(e),
                }
            } else {
                None
            }
        } else {
            None
        };
        let predicate = q.predicate.resolve(&mut |outer_field, nested| {
            use crate::ks::{host::Column, sql::Predicate};
            if let Some(outer) = area.fields.values()
                .find(|f| outer_field != "OID" && f.name == outer_field && f.kind != 5)
            {
                let [Column::Field(name)] = nested.projection.0.as_slice() else {
                    return Err("IN subquery column has incompatible type".into());
                };
                let inner = schema.area(&nested.area)
                    .and_then(|a| a.fields.values().find(|f| f.name == *name && f.kind == outer.kind))
                    .ok_or("IN subquery column has incompatible type")?;
                let source = self.query_select(scope, nested)?;
                if source.is_empty() { return Ok(Predicate::None); }
                let fallback;
                let targets = match driving_ids.as_deref() {
                    Some(ids) => ids,
                    None => {
                        fallback = self.query_select(scope, &Self::subquery_driver(q))?;
                        &fallback
                    }
                };
                if targets.is_empty() { return Ok(Predicate::None); }
                *join = crate::ks::host::JoinState::NoMatches;
                return self.scalar_semijoin(scope, (targets, outer), (&source, inner));
            }
            let mut restricted = nested.clone();
            if let Some(driving) = &driving_ids {
                let projected = match nested.projection.0.as_slice() {
                    [crate::ks::host::Column::Oid] => Some("OID"),
                    [crate::ks::host::Column::Field(name)] => Some(name.as_str()),
                    _ => None,
                };
                if let Some(projected) = projected {
                    let attr = if outer_field.eq_ignore_ascii_case("OID") {
                        None
                    } else {
                        Some(
                            area.fields
                                .values()
                                .find(|f| f.name == outer_field && f.kind == 5)
                                .ok_or("IN requires link field")?
                                .id,
                        )
                    };
                    let mut targets = std::collections::BTreeSet::new();
                    for &oid in driving {
                        if let Some(attr) = attr {
                            if let Some(r) = self.read(scope, oid)? {
                                for f in
                                    r.fields.iter().filter(|f| f.id == attr && f.wire_type == 5)
                                {
                                    if let super::fields::Value::Integer(id) = f.value {
                                        targets.insert(id);
                                    }
                                }
                            }
                        } else {
                            targets.insert(oid);
                        }
                    }
                    restricted.predicate = crate::ks::sql::Predicate::And(
                        Box::new(restricted.predicate),
                        Box::new(crate::ks::sql::Predicate::oid_set(
                            projected,
                            &targets.into_iter().collect::<Vec<_>>(),
                        )),
                    );
                }
            }
            let ids = self.query_select(scope, &restricted)?;
            if let [crate::ks::host::Column::Field(name)] = nested.projection.0.as_slice() {
                let area = schema.area(&nested.area).ok_or("subquery area missing")?;
                let field = area
                    .fields
                    .values()
                    .find(|f| f.name == *name && f.kind == 5)
                    .ok_or("IN subquery column must be a link")?;
                let mut links = std::collections::BTreeSet::new();
                self.visit_attributes(scope, &ids, |_, record, _| {
                    for f in record.0.fields.iter().filter(|f| f.id == field.id && f.wire_type == 5) {
                        if let super::fields::Value::Integer(id) = f.value { links.insert(id); }
                    }
                    if links.len() > crate::ks::sql::MAX_SQL_ROWS { return Err("subquery link limit".into()); }
                    Ok(())
                })?;
                Ok(Predicate::oid_set(outer_field, &links.into_iter().collect::<Vec<_>>()))
            } else {
                if ids.len() > crate::ks::sql::MAX_SQL_ROWS {
                    return Err("SQL subquery row limit".into());
                }
                Ok(Predicate::oid_set(outer_field, &ids))
            }
        })?;
        if predicate.has_empty_context() {
            self.check_context_cursor(scope, area, &predicate)?;
        }
        let fulltext = RefCell::new(super::free_text::ResultData::default());
        let predicate = if predicate.has_context() {
            // Hyperlinks have a direct target/bookmark index. Only a
            // word search benefits from a separate query of candidate OIDs.
            let mut restriction = None;
            let mut residual = crate::ks::sql::BoundPredicate::All;
            if predicate.needs_text_filter() {
                let mut driving = q.clone();
                driving.predicate = predicate.without_context();
                driving.order.clear();
                driving.order_kinds.clear();
                driving.projection = crate::ks::host::Projection::new(vec![crate::ks::host::Column::Oid]);
                let filter = driving.predicate.bind_in(area, Some(&self.root))?;
                if filter.index_cost() < 100000 {
                    match self.query_select(scope, &driving) {
                        Ok(ids) => restriction = Some(ids.into_iter().collect::<std::collections::BTreeSet<_>>()),
                        Err(e) if e.contains("limit") => {}
                        Err(e) => return Err(e),
                    }
                }
                if !q.predicate.has_subquery() { residual = filter; }
            }
            use crate::ks::sql::Search;
            predicate.resolve_context(&|search| match search {
                Search::Hyperlink(target, label) => self.hyperlink_sources(scope, area.id, target, label),
                Search::FreeText(s, rules) => {
                    let result = self.free_text_search(
                        scope,
                        area.id,
                        s,
                        rules,
                        restriction.as_ref(),
                        &residual,
                    )?;
                    let ids = result.ranks.keys().copied().collect();
                    let mut all = fulltext.borrow_mut();
                    for (id, rank) in result.ranks {
                        let total = all.ranks.entry(id).or_default();
                        *total = total.saturating_add(rank);
                    }
                    all.statistics.extend(result.statistics);
                    Ok(ids)
                }
                Search::Contains(s) => {
                    // CONTAINS(*) searches document text. The word index also
                    // holds titles, which are queried separately by KODEKS_NAME.
                    if !area.fields.values().any(|f| f.kind == 4 || f.flags & 32 != 0) {
                        crate::ks::sql::validate_context(s)?;
                        return Ok(Vec::new());
                    }
                    self.context_search(scope, area, s, restriction.as_ref())
                }
            })?
        } else {
            predicate
        }
        .bind_in(area, Some(&self.root))?;
        let (predicate, resolved_links) = self.resolve_sql_links(scope, area, &predicate)?;
        // Area P requests SELECT OBJECT ORDER BY the name. Keep only identities
        // and index keys; materialize the records that the KS cursor visits.
        let name_order = q
            .order
            .first()
            .filter(|(name, _)| {
                !bound_list && !q.predicate.has_context()
                    && q.order.len() == 1
                    && area
                        .fields
                        .get(&1)
                        .is_some_and(|f| f.kind == 2 && (f.name == *name
                            || q.order_kinds.first() == Some(&crate::ks::sql::OrderKind::Name)))
                    && self.mounts(scope).is_ok_and(|mounts| {
                        mounts
                            .iter()
                            .filter_map(|m| m.schema.areas.get(&area.id))
                            .all(|a| {
                                a.fields
                                    .get(&1)
                                    .is_some_and(|f| f.kind == 2 && f.flags & 1 != 0)
                            })
                    })
            })
            .map(|(_, desc)| *desc);
        let (ids, indexed) = if let Some(ids) = predicate.oid_candidates()
            .filter(|ids| !resolved_links || ids.len() <= 64) {
            (ids, false)
        } else {
            (
                self.indexed_query(scope, area.id, &predicate, name_order)?,
                true,
            )
        };
        if indexed && name_order.is_some() {
            return Ok(ids);
        }
        if indexed
            && q.order
                .iter()
                .all(|(name, _)| name.eq_ignore_ascii_case("OID"))
        {
            let mut ids = ids;
            if q.order.first().is_some_and(|(_, desc)| *desc) {
                ids.reverse();
            }
            return Ok(ids);
        }
        if ids.len() > crate::ks::sql::MAX_SQL_ROWS {
            return Err("SQL materialized row limit".into());
        }
        // Old index hits cannot override an updated record or a tombstone.
        let mut live = Vec::new();
        let scalar_only = predicate.scalar_only();
        if scalar_only && ids.len() > 64 {
            self.visit_attributes(scope, &ids, |id, r, _| {
                if r.0.area == area.id && predicate.matches_record(area, id, &r.0) { live.push((id, r.0)); }
                Ok(())
            })?;
            // Preserve candidate order before the stable SQL sorter.
            let positions = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect::<BTreeMap<_,_>>();
            live.sort_unstable_by_key(|(id, _)| positions[id]);
        } else {
            for id in ids {
                let record = if scalar_only { self.attributes(scope, id)?.map(|r| r.0) }
                    else { self.read(scope, id)? };
                if let Some(r) = record {
                    if r.area == area.id && predicate.matches_record(area, id, &r) { live.push((id, r)); }
                }
            }
        }
        let mut fulltext = fulltext.into_inner();
        super::free_text::normalize(&mut fulltext.ranks);
        let mut order = Vec::new();
        for (i, (name, descending)) in q.order.iter().enumerate() {
            if name.eq_ignore_ascii_case("FREETEXT_RANK") {
                order.push((Some(u16::MAX), *descending));
                continue;
            }
            if name.eq_ignore_ascii_case("OID") {
                order.push((None, *descending));
                continue;
            }
            let f = if q.order_kinds.get(i) == Some(&crate::ks::sql::OrderKind::Name) {
                area.fields.get(&1)
            } else {
                area.fields.values().find(|f| f.name == *name)
            }
                .ok_or_else(|| format!("SQL sort field {name} absent"))?;
            if !matches!(f.kind, 1 | 2 | 3 | 5 | 12 | 13) {
                return Err(format!(
                    "SQL sorting native type {} is not implemented",
                    f.kind
                ));
            }
            order.push((Some(f.id), *descending));
        }
        let ids = self.sort_records(scope, area, &order, live, &fulltext.ranks, bound_list)?;
        if std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1")
            && _measure.start.elapsed().as_millis() > 100
        {
            let description = format!("{:?}", q.predicate)
                .chars()
                .take(500)
                .collect::<String>();
            eprintln!(
                "DB slow query: {} ms, {} rows, area={}, predicate={}",
                _measure.start.elapsed().as_millis(),
                ids.len(),
                q.area,
                description
            );
        }
        self.store_fulltext(scope, q, fulltext);
        Ok(ids)
    }

    fn store_fulltext(
        &self, scope: u32, q: &crate::ks::sql::Select, fulltext: super::free_text::ResultData,
    ) {
        if !fulltext.statistics.is_empty() {
            let mut cache = self.fulltext.borrow_mut();
            if cache.len() >= 512 {
                cache.clear();
                self.queries.borrow_mut().clear();
            }
            cache.insert((scope, format!("{q:?}")), fulltext);
        }
    }
    fn free_text_search(
        &self,
        scope: u32,
        area: u16,
        text: &str,
        rules: Option<&crate::ks::sql::FreeTextLinks>,
        restriction: Option<&std::collections::BTreeSet<u32>>,
        statistics_filter: &crate::ks::sql::BoundPredicate,
    ) -> Result<super::free_text::ResultData, String> {
        let rules = match rules {
            Some(rules) => Some(rules.resolve(self.shared_schema(scope)?.as_ref(), "")?),
            None => None,
        };
        let terms = super::free_text::terms(text)?;
        let selected = self.selected_postings(scope, area, &terms, restriction, statistics_filter)?;
        let mut result = match &selected {
            Some(postings) => postings.intersect(&terms),
            None => self.free_text_postings(scope, area, &terms, restriction, statistics_filter)?,
        };
        // Preserve the cheap intersection for ordinary document searches.
        if terms.len() > 1 && result.ranks.len() < super::free_text::MIN_HITS {
            super::free_text::widen(
                &mut result,
                |term, subset| {
                    if let Some(postings) = &selected {
                        return Ok(postings.scores(term, subset));
                    }
                    let one = [term.to_owned()];
                    let hits = self.free_text_postings(
                        scope, area, &one, subset.or(restriction), statistics_filter,
                    )?;
                    Ok(hits.ranks)
                },
                |combined| self.add_link_weights(scope, combined, rules),
            )?;
        } else {
            self.add_link_weights(scope, &mut result, rules)?;
        }
        result.statistics.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        Ok(result)
    }

    fn free_text_postings(
        &self,
        scope: u32,
        area: u16,
        terms: &[String],
        restriction: Option<&std::collections::BTreeSet<u32>>,
        statistics_filter: &crate::ks::sql::BoundPredicate,
    ) -> Result<super::free_text::ResultData, String> {
        use std::collections::{BTreeSet, HashSet};
        let profile_started = std::time::Instant::now();
        let profile = std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1");
        let dictionary = super::morphology::load(&self.root)?;
        let mut result = super::free_text::ResultData::default();
        let mut candidates: Option<BTreeSet<u32>> = restriction.cloned();
        let mut counts = Vec::new();
        let mut memberships: Vec<Vec<(u32, HashSet<u32>)>> = Vec::new();
        let mut term_weights = Vec::new();
        let mut membership_budget = 0;
        for word in terms {
            let (forms, in_dictionary) = dictionary.forms_with_origin(word);
            let exact = encoding_rs::WINDOWS_1251.encode(word).0;
            let mut ids = BTreeSet::new();
            let mut statistics = Vec::new();
            let mut membership = Vec::new();
            let mut stat_mounts = std::collections::BTreeMap::new();
            let mut weights_by_mount = BTreeMap::new();
            let stat_key = (
                scope,
                format!(
                    "{area}:{statistics_filter:?}:{}",
                    forms.iter().cloned().collect::<Vec<_>>().join(" ")
                ),
            );
            let cached = self.word_statistics.borrow().get(&stat_key).copied();
            let prefixes = super::morphology::prefixes(&forms);
            for mount in self.mounts(scope)? {
                if !mount.schema.areas.contains_key(&area) {
                    continue;
                }
                let path = super::script_volume_path(&self.root, &mount.key);
                let mut index = super::mainkey::MainKey::open(&path)?;
                let mut mount_hits = HashSet::new();
                let mut mount_statistics = HashSet::new();
                let mut mount_weights = BTreeMap::<u32, u32>::new();
                // Filter statistics before merging the postings. Otherwise
                // even a small OID range causes overlay resolution for
                // every document in the database containing this word.
                let allowed = if cached.is_some() {
                    Vec::new()
                } else {
                    match self.engine.indexed_volume(&mount.key, area, statistics_filter)? {
                        Some(ids) => ids,
                        None => self.extra.indexed_volume(&mount.key, area, statistics_filter)?
                            .unwrap_or_default(),
                    }
                };
                for prefix in &prefixes {
                    let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(prefix);
                    let (hits, stat, weights) = index.word_weights(
                        &bytes,
                        true,
                        Some(&forms),
                        candidates.as_ref(),
                        crate::ks::sql::MAX_INDEX_CANDIDATES,
                        Some(if in_dictionary { &exact } else { &[] }),
                        Some(&allowed),
                    )?;
                    for (oid, score) in weights {
                        let total = mount_weights.entry(oid).or_default();
                        *total = total.saturating_add(score);
                    }
                    statistics.extend(stat.iter().copied());
                    mount_statistics.extend(stat);
                    mount_hits.extend(hits);
                    if statistics.len() > 16_000_000 {
                        return Err("FREETEXT statistics budget exceeded".into());
                    }
                }
                stat_mounts.insert(mount.volume.id, mount_statistics);
                weights_by_mount.insert(mount.volume.id, mount_weights);
                membership_budget += mount_hits.len();
                if membership_budget > 4_000_000 {
                    return Err("FREETEXT posting budget exceeded; narrow the search".into());
                }
                ids.extend(mount_hits.iter().copied());
                membership.push((mount.volume.id, mount_hits));
                if ids.len() > crate::ks::sql::MAX_INDEX_CANDIDATES {
                    return Err("FREETEXT candidate limit (8000000); narrow the search".into());
                }
            }
            memberships.push(membership);
            term_weights.push(weights_by_mount);
            candidates = Some(ids);
            statistics.sort_unstable();
            statistics.dedup();
            let count = if let Some(count) = cached {
                count
            } else {
                let mut pending: BTreeSet<_> = statistics.into_iter().collect();
                let mut count = 0;
                for mount in self.mounts(scope)?.iter().rev() {
                    if pending.is_empty() {
                        break;
                    }
                    let path = super::script_volume_path(&self.root, &mount.key);
                    let hits = super::mainkey::MainKey::open(&path)?
                        .lookup_many(&pending.iter().copied().collect::<Vec<_>>())?;
                    for e in hits {
                        pending.remove(&e.oid);
                        // The statistics pass already resolves overlays in
                        // reverse order, including tombstones. Reuse that
                        // winning mount when validating/ranking the hits.
                        self.cache_record_mount(scope, e.oid,
                            (e.block != u32::MAX).then_some(mount.volume.id));
                        if e.block != u32::MAX
                            && stat_mounts
                                .get(&mount.volume.id)
                                .is_some_and(|s| s.contains(&e.oid))
                        {
                            count += 1;
                        }
                    }
                }
                let mut cache = self.word_statistics.borrow_mut();
                if cache.len() >= 512 {
                    cache.clear();
                }
                cache.insert(stat_key, count);
                count
            };
            counts.push(count);
            result.statistics.push((word.clone(), count));
        }
        let candidates = candidates.unwrap_or_default();
        if profile { eprintln!("FREETEXT postings/statistics: {} ms, candidates={}", profile_started.elapsed().as_millis(), candidates.len()); }
        // Candidate/posting budgets are enforced while reading the indexes.
        // Apply the ordinary SQL result limit after winning-volume and area
        // filtering, without a separate 10,000-hit limit for full-text search.
        let candidates = candidates.into_iter().collect::<Vec<_>>();
        self.visit_attributes(scope, &candidates, |id, record, mount| {
                // Validate winning-volume index membership only after intersection.
                // An old version's posting must not match a newer unindexed copy.
                if !memberships.iter().all(|term| {
                    term.iter()
                        .any(|(v, ids)| *v == mount.volume.id && ids.contains(&id))
                }) {
                    return Ok(());
                }
                let rank = term_weights
                    .iter()
                    .zip(&counts)
                    .map(|(by_mount, count)| {
                        let weight = by_mount
                            .get(&mount.volume.id)
                            .and_then(|m| m.get(&id))
                            .copied()
                            .unwrap_or(0);
                        weight.saturating_mul(super::free_text::rarity(*count))
                    })
                    .fold(0u32, u32::saturating_add);
                if record.0.area == area && rank != 0 {
                    result.ranks.insert(id, rank);
                }
            Ok(())
        })?;
        if profile { eprintln!("FREETEXT winning records: {} ms cumulative, ranks={}", profile_started.elapsed().as_millis(), result.ranks.len()); }
        Ok(result)
    }

    fn add_link_weights(
        &self, scope: u32, result: &mut super::free_text::ResultData, rules: Option<[u16; 3]>,
    ) -> Result<(), String> {
        // The strongest 39 hits contribute one eighth of
        // their raw weight to matching documents referenced by their fields.
        let mut strongest = result
            .ranks
            .iter()
            .map(|(&id, &rank)| (id, rank))
            .collect::<Vec<_>>();
        if strongest.len() > 39 {
            strongest.select_nth_unstable_by(39, |a, b| {
                b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0))
            });
            strongest.truncate(39);
        }
        strongest.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for &(id, score) in &strongest {
            if score < 8 {
                continue;
            }
            if let Some(record) = self.attributes(scope, id)? {
                for field in record.0.fields.iter().filter(|f| f.wire_type == 5) {
                    if let super::fields::Value::Integer(target) = field.value {
                        if target != id {
                            if let Some(rank) = result.ranks.get_mut(&target) {
                                *rank = rank.saturating_add(score / 8);
                            }
                        }
                    }
                }
            }
        }
        if let Some([area, from, to]) = rules {
            self.add_indirect_weights(scope, &mut result.ranks, &strongest, area, from, to)?;
        }
        Ok(())
    }

    // The optional FREETEXT arguments describe a second set of edges:
    // a row in the specified area maps its first nonzero source reference
    // to all its target references. Only existing hits receive weight.
    fn add_indirect_weights(
        &self, scope: u32, ranks: &mut BTreeMap<u32, u32>, strongest: &[(u32, u32)],
        area: u16, from: u16, to: u16,
    ) -> Result<(), String> {
        use crate::ks::sql::BoundPredicate;
        use super::fields::Value;
        if ranks.len() < 2 || strongest.is_empty() {
            return Ok(());
        }
        let schema = self.shared_schema(scope)?;
        let Some(definition) = schema.areas.get(&area) else { return Ok(()) };
        if ![from, to].iter().all(|id| definition.fields.get(id).is_some_and(|f| f.kind == 5)) {
            return Ok(());
        }
        let mut sources = strongest.iter().map(|&(id,_)| id).collect::<Vec<_>>();
        sources.sort_unstable();
        let filter = BoundPredicate::Set {
            attribute: Some(from), ids: std::sync::Arc::new(sources),
        };
        let candidates = self.indexed_query(scope, area, &filter, None)?;
        // Evaluate in row order, even when the winning records are in
        // different volumes. Repeated edges contribute independently.
        for oid in candidates {
            crate::execution::check()?;
            let Some(record) = self.attributes(scope, oid)? else { continue };
            if record.0.area != area { continue; }
            let links = |id| record.0.fields.iter().filter_map(move |f| match f.value {
                Value::Integer(n) if f.id == id && f.wire_type == 5 && n != 0 => Some(n),
                _ => None,
            });
            let Some(source) = links(from).next() else { continue };
            for target in links(to).filter(|&id| id != source) {
                let contribution = ranks.get(&source).copied().unwrap_or(0) / 8;
                if let Some(rank) = ranks.get_mut(&target) {
                    *rank = rank.saturating_add(contribution);
                }
            }
        }
        Ok(())
    }
}
