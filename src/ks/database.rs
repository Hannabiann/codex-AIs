//! Database identities shared by KS documents, volumes and SQL connections.
use crate::db::{fields::Record, schema::Schema};
#[derive(Clone, Debug)]
pub struct Volume {
    // id is the internal mount key. serial is the number that KS sees,
    // allocated separately in each DataBase and never recycled on Remove.
    pub id: u32,
    pub serial: u32,
    // The mode requested by KS is observable even where the HTTP policy
    // forbids changes. DatabaseHost::volume_writable remains authoritative.
    pub open_for_update: bool,

    pub instance: std::sync::Arc<()>,
    pub stats: VolumeStats,
    pub name: String,
    pub title: String,
    pub update: u16,
    pub lease: Option<std::sync::Arc<VolumeLease>>,
}
#[derive(Clone, Copy, Debug)]
pub struct VolumeStats {
    pub epoch: u64,
    pub version: u16,
    pub format: u16,
    pub maxdoc: u32,
    pub size: u64,
    pub demo: bool,
    pub has_words: bool,
    pub file_read_only: bool,
    pub signed: bool,
}
impl Volume {
    pub fn handle(mut self) -> Self {
        self.instance = std::sync::Arc::new(());
        self
    }
}
#[derive(Debug)]
pub struct VolumeLease {
    pub id: u32,
    pub scope: std::sync::Weak<std::sync::Mutex<SharedScope>>,
}
impl Drop for VolumeLease {
    fn drop(&mut self) {
        if let Some(scope) = self.scope.upgrade() {
            if let Ok(mut scope) = scope.lock() {
                let len = scope.mounts.len();
                scope.mounts.retain(|m| m.volume.id != self.id);
                if scope.mounts.len() == len {
                    return;
                }
                scope.counters.removed = scope.counters.removed.wrapping_add(1);
                scope.revision = scope.revision.saturating_add(1);
            }
        }
    }
}
/// A transferable mount table, not a borrowed engine or worker-local cursor.
#[derive(Clone, Debug)]
pub struct SharedMount {
    pub volume: Volume,
    pub key: String,
    pub writable: bool,
    pub operational: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub schema: std::sync::Arc<Schema>,
    pub lease: Option<std::sync::Weak<VolumeLease>>,
}
/// A mount gets its serial from the successful opens only. Database.Version
/// also counts Remove calls, even when the volume was already detached.
#[derive(Clone, Copy, Debug, Default)]
pub struct MountCounters {
    pub opened: u32,
    pub removed: u32,
}
#[derive(Debug)]
pub struct SharedScope {
    pub id: u32,
    pub root: std::path::PathBuf,
    pub revision: u64,
    pub counters: MountCounters,
    pub mounts: Vec<SharedMount>,
}
pub type ScopeHandle = std::sync::Arc<std::sync::Mutex<SharedScope>>;
/// The primary DataBase after the catalog's startup has finished. This
/// carries mount descriptors, never a cursor, reader or transaction.
pub struct CatalogMounts {
    pub root: std::path::PathBuf,
    pub mounts: Vec<SharedMount>,
    pub counters: MountCounters,
    pub next_mount: u32,
    pub schema: Option<std::sync::Arc<Schema>>,
}
/// Shared, immutable SQL membership with demand-driven ordering. Positions
/// belong to ResultSet handles, so cloned handles can seek independently.
#[derive(Clone, Debug)]
pub struct ObjectCursor {
    pub area: u16,
    pub estimated: usize,
    pub rows: std::sync::Arc<std::sync::Mutex<dyn ObjectRows>>,
}
pub trait ObjectRows: std::fmt::Debug + Send {
    fn row(&mut self, position: usize) -> Result<Option<u32>, String>;
    fn all(&mut self) -> Result<Vec<u32>, String>;
    fn len(&mut self) -> Result<usize, String>;
    fn failed(&self) -> bool;
}
pub enum DeleteError {
    Missing,
    ReadOnly,
    Failed(String),
}
impl From<String> for DeleteError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}
pub trait DatabaseHost {
    fn catalog_mounts(&self) -> Option<CatalogMounts>;
    fn restore_catalog(&mut self, catalog: &CatalogMounts) -> Result<(), String>;
    fn export_scope(&self, _scope: u32) -> Option<ScopeHandle> { None }
    fn import_scope(&mut self, _scope: &ScopeHandle) -> Result<(), String> {
        Err("Shared DataBase context is not configured".into())
    }
    /// Ordered reverse-reference closure for a read-only deletion preview.
    /// None preserves the stored KS implementation on unsupported hosts.
    fn reverse_link_closure(&self, _scope: u32, _oid: u32, _cascade: bool, _all: bool) -> Result<Option<Vec<u32>>, String> {
        Ok(None)
    }
    fn kod_target_path(&self, _scope: u32, _volume: u32) -> Result<std::path::PathBuf, String> {
        Err("KOD import requires a writable database".into())
    }
    fn select_list(&self,_sql:&str,_list:&super::host::BoundList)->Result<super::host::QueryData,String>{
        Err("SQL document list is not configured".into())
    }
    /// Locate a bounded cursor window without loading its records.
    fn prepare_cursor(&self, _scope: u32, _oids: &[u32]) -> Result<(), String> {
        Ok(())
    }
    fn object_cursor(
        &self,
        _scope: u32,
        _sql: &str,
    ) -> Result<Option<ObjectCursor>, String> {
        Ok(None)
    }
    fn delete_document_from_volume(
        &mut self,
        _scope: u32,
        _oid: u32,
        _hole: bool,
        _volume: u32,
    ) -> Result<(), DeleteError> {
        Err(DeleteError::Failed(
            "Volume-specific document deletion is not configured".into(),
        ))
    }
    fn delete_document(
        &mut self,
        _scope: u32,
        _oid: u32,
        _hole: bool,
        _expected: &Record,
    ) -> Result<(), String> {
        Err("Persistent document deletion is not configured".into())
    }
    fn volume_writable(&self, _scope: u32, _volume: u32) -> Result<bool, String> {
        Ok(false)
    }
    fn volume_schema(&self, _scope: u32, _volume: u32) -> Result<Schema, String> {
        Err("Volume schema requires a mounted database".into())
    }
    fn shared_volume_schema(&self, scope: u32, volume: u32) -> Result<std::sync::Arc<Schema>, String> {
        self.volume_schema(scope, volume).map(std::sync::Arc::new)
    }
    fn write_volume(&self, _scope: u32, _area: u16) -> Result<Volume, String> {
        Err("No writable volume for this document area".into())
    }
    /// Explicit-volume writes preserve distinct OIDs with the same displayed name.
    fn import_case_document(&mut self, _scope: u32, _volume: u32, _record: &Record) -> Result<(), String> {
        Err("Case KOD import requires a writable database".into())
    }
    fn select_indexed(
        &self,
        _scope: u32,
        _sql: &str,
    ) -> Result<Option<super::host::QueryData>, String> {
        Ok(None)
    }
    fn reserve_document(&mut self, _scope: u32, _area: u16) -> Result<u32, String> {
        Err("Persistent document writes are not configured".into())
    }
    fn write_document(
        &mut self,
        _scope: u32,
        _record: &Record,
        _expected: Option<&Record>,
    ) -> Result<(), String> {
        Err("Persistent document writes are not configured".into())
    }
    /// Batch hint for consecutive KS updates. It does not lock a Document.
    fn set_write_batch(&mut self, scope: u32, enabled: bool) -> Result<(), String>;
    fn end_write_batches(&mut self);
    fn finish_profile(&self) {}
    /// Detach contexts no longer reachable from the interpreter. Scope zero
    /// belongs to the catalog and must always survive request cleanup.
    fn retain_scopes(&mut self, _live: &std::collections::BTreeSet<u32>) {}
    fn document_revision(&self, _scope: u32, _oid: u32) -> Result<Option<u16>, String> {
        Ok(None)
    }
    fn create(&mut self) -> Result<u32, String>;
    fn open_catalog(&mut self, _path: &str) -> Result<Option<u32>, String> {
        Ok(None)
    }
    fn open(
        &mut self,
        scope: u32,
        path: &str,
        flags: &[bool],
    ) -> Result<Volume, super::runtime::OpenError>;
    /// Script-owned mounts follow the lifetime of the returned Volume.
    /// Engine-owned mounts (authentication and catalog initialization) use open.
    fn open_script(&mut self, scope:u32, path:&str, flags:&[bool]) -> Result<Volume, super::runtime::OpenError> {
        self.open(scope, path, flags)
    }
    /// Create a new DB40 volume by copying an existing mounted volume and
    /// attach the copy to the script-owned database.  The template is passed
    /// as a Volume handle so the operation stays independent of form names.
    fn create_from_template(
        &mut self,
        _scope: u32,
        _path: &str,
        _template_scope: u32,
        _template: u32,
    ) -> Result<Volume, super::runtime::OpenError> {
        Err(super::runtime::OpenError::Unsupported(
            "DataBase.Create requires a writable database host".into(),
        ))
    }
    /// Validate all native indexes of one mounted volume. The returned pairs
    /// are the area/attribute indexes that need rebuilding.
    fn test_indexes(&self, _scope: u32, _volume: u32) -> Result<Vec<(u16, u16)>, String> {
        Err("Volume.TestIndexes requires a mounted database".into())
    }
    /// Rebuild the native index image atomically through the host journal.
    fn reindex(&mut self, _scope: u32, _volume: u32) -> Result<(), String> {
        Err("Volume.Reindex requires a writable database".into())
    }
    /// Rebuild an index and report the legacy KDB progress stages.
    fn reindex_with_progress(
        &mut self,
        scope: u32,
        volume: u32,
        _progress: &mut dyn FnMut(u32, u64, u64),
    ) -> Result<(), String> {
        self.reindex(scope, volume)
    }
    /// Resolve and rebuild a mounted volume by the path used by legacy KS.
    fn reindex_path(&mut self, _scope: u32, _path: &str) -> Result<(), String> {
        Err("DataBase.Reindex requires a writable database".into())
    }
    fn remove(&mut self, scope: u32, volume: Option<u32>) -> Result<(), String>;
    fn volumes(&self, scope: u32) -> Result<Vec<Volume>, String>;
    fn schema(&self, scope: u32) -> Result<Schema, String>;
    fn shared_schema(&self, scope: u32) -> Result<std::sync::Arc<Schema>, String> {
        Ok(std::sync::Arc::new(self.schema(scope)?))
    }
    fn read(&self, scope: u32, oid: u32) -> Result<Option<Record>, String>;
    fn read_versioned(&self, scope: u32, oid: u32) -> Result<Option<(Record, Option<u16>)>, String> {
        let Some(record) = self.read(scope, oid)? else { return Ok(None); };
        Ok(Some((record, self.document_revision(scope, oid)?)))
    }
    /// Optional native DB40 frame including original compressed fields.
    /// Only available for an unchanged version in the caller's current view.
    fn encoded_record(&self, _scope: u32, _oid: u32, _record: &Record)
        -> Result<Option<Vec<u8>>, String> { Ok(None) }
    fn metadata(
        &self,
        scope: u32,
        oid: u32,
    ) -> Result<Option<crate::db::fields::RecordMetadata>, String> {
        Ok(self.read(scope, oid)?.as_ref().map(Into::into))
    }
    fn named(&self, _scope: u32, _name: &str) -> Result<Option<Record>, String> {
        Err("named URL lookup requires a mounted database".into())
    }
    fn database_version(&self, _scope: u32) -> Result<u32, String> {
        Err("Missing database".into())
    }
    fn volume_stats(&self, volume: &Volume) -> Result<VolumeStats, String> { Ok(volume.stats) }
    fn in_oper_update(&self, _scope: u32, _oid: u32) -> Result<bool, String> {
        Err("Document.inOperUpd requires mounted database context".into())
    }
    fn document_volume(&self, _scope: u32, _oid: u32) -> Result<Volume, String> {
        Err("document volume requires mounted database context".into())
    }
    fn attribute(&self, scope: u32, oid: u32, name: &str) -> Result<u16, String>;
    /// Joined areas sort their local row positions with the same DB4 keys
    /// as a standalone SELECT, including multiple values of the leading key.
    fn ordered_rows(
        &self,
        scope: u32,
        area: &crate::db::schema::Area,
        order: &[(Option<u16>, bool)],
        records: Vec<(u32, Record)>,
    ) -> Result<Vec<u32>, String>;
    /// A union walks all positions of each member's leading index.
    fn union_positions(
        &self,
        scope: u32,
        members: &std::collections::BTreeMap<u32, &crate::db::schema::Area>,
        field: Option<&str>,
        descending: bool,
    ) -> Result<Vec<u32>, String>;
    fn query(&self, scope: u32, sql: &str) -> Result<Vec<u32>, String>;
    /// Keep the cursor-open state with the row identities. A scalar
    /// semijoin can have two nonempty inputs and no matching pairs.
    fn query_plan(
        &self, scope: u32, query: &super::sql::Select,
    ) -> Result<super::host::QueryData, String>;
    fn has_area_row(&self, scope: u32, _area: u16, sql: &str) -> Result<bool, String> {
        Ok(!self.query(scope, sql)?.is_empty())
    }
    fn fulltext_result(
        &self,
        _scope: u32,
        _sql: &str,
    ) -> Result<crate::db::free_text::ResultData, String> {
        Ok(Default::default())
    }
    /// A statement captures result positions. Values belong to the document
    /// at a cursor position, not to the execution of the statement.
    fn select_cursor(&self, scope: u32, sql: &str) -> Result<super::host::QueryData, String> {
        self.select_data(scope, sql, true)
    }
    /// Projection-only reads may omit stream bodies when no projected field
    /// needs them. The partial record must never escape into Document access.
    fn read_projection(&self, scope: u32, oid: u32, _fields: &[Option<(u16, u16)>]) -> Result<Option<Record>, String> {
        self.read(scope, oid)
    }
    fn project_row(
        &self,
        scope: u32,
        oid: u32,
        area: u16,
        fields: &[Option<(u16, u16)>],
    ) -> Result<Vec<super::host::ColumnValues>, String> {
        crate::execution::check()?;
        let record = self
            .read_projection(scope, oid, fields)?
            .ok_or_else(|| super::host::api_error(603, ""))?;
        self.project_record(oid, area, fields, &record)
    }
    fn project_record(
        &self,
        oid: u32,
        area: u16,
        fields: &[Option<(u16, u16)>],
        record: &Record,
    ) -> Result<Vec<super::host::ColumnValues>, String> {
        use super::host::ColumnValues;
        if record.area != area {
            return Err(format!("SQL result area mismatch for OID {oid}"));
        }
        let mut row = Vec::with_capacity(fields.len());
        for field in fields {
            let Some((id, kind)) = *field else {
                row.push(ColumnValues::Identity);
                continue;
            };
            if matches!(kind, 4 | 8 | 14) {
                row.push(ColumnValues::StreamRef {
                    oid: oid,
                    field: id,
                    kind,
                    present: record.fields.iter().any(|f| f.id == id && f.wire_type == kind),
                });
                continue;
            }
            if kind == 1 || kind == 12 {
                let mut values = Vec::new();
                for f in record
                    .fields
                    .iter()
                    .filter(|f| f.id == id && f.wire_type == kind)
                {
                    let p = match &f.value {
                        crate::db::fields::Value::Date([0, 0, 0, 0]) => {
                            values.push(super::date::SqlDate::EMPTY);
                            continue;
                        }
                        crate::db::fields::Value::Date(b) => [
                            i16::from_le_bytes([b[0], b[1]]) as i64,
                            b[2] as i64 - 1,
                            b[3] as i64,
                            0,
                            0,
                            0,
                            0,
                        ],
                        crate::db::fields::Value::Timestamp(b) => [
                            u16::from_be_bytes([b[0], b[1]]) as i64,
                            b[2] as i64 - 1,
                            b[3] as i64,
                            b[4] as i64,
                            b[5] as i64,
                            b[6] as i64,
                            b[7] as i64 * 10,
                        ],
                        _ => return Err("SQL date field type mismatch".into()),
                    };
                    values.push(super::date::SqlDate::from_parts(p)?);
                }
                row.push(if kind == 12 { ColumnValues::Timestamps(values) }
                         else { ColumnValues::Dates(values) });
                continue;
            }
            if kind == 13 {
                let values = record
                    .fields
                    .iter()
                    .filter(|f| f.id == id && f.wire_type == kind)
                    .map(|f| match &f.value {
                        crate::db::fields::Value::Decimal(b) => Ok(*b),
                        _ => Err("SQL decimal field type mismatch".to_string()),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                row.push(ColumnValues::Decimals(values));
                continue;
            }
            if kind == 5 {
                let mut values = Vec::new();
                for f in record
                    .fields
                    .iter()
                    .filter(|f| f.id == id && f.wire_type == kind)
                {
                    let crate::db::fields::Value::Integer(value) = f.value else {
                        return Err(format!(
                            "SQL link projection type mismatch: OID {oid}, field {id}"
                        ));
                    };
                    if f.wire_type != kind {
                        return Err(format!("SQL field {id} wire/schema type mismatch"));
                    }
                    values.push(value);
                }
                row.push(ColumnValues::Links(values));
                continue;
            }
            // Keep storage order for array access. Scalar string access
            // chooses the final occurrence (verified with native reports).
            let mut values = Vec::new();
            for f in record
                .fields
                .iter()
                .filter(|f| f.id == id && f.wire_type == kind)
            {
                let crate::db::fields::Value::String(raw) = &f.value else {
                    return Err(format!(
                        "SQL string projection type mismatch: OID {oid}, field {id}"
                    ));
                };
                if f.wire_type != kind {
                    return Err(format!("SQL field {id} wire/schema type mismatch"));
                }
                // Keep the per-field guard; the total result has no 4 MiB cap.
                if raw.len() > 4 * 1024 * 1024 {
                    return Err("SQL string field byte limit".into());
                }
                let text = crate::db::decode(raw);
                values.push(text);
            }
            row.push(ColumnValues::Strings(values));
        }
        Ok(row)
    }
    fn select(&self, scope: u32, sql: &str) -> Result<super::host::QueryData, String> {
        self.select_data(scope, sql, false)
    }
    fn select_data(&self, scope: u32, sql: &str, cursor: bool) -> Result<super::host::QueryData, String> {
        if let Some(mut data) = self.select_indexed(scope, sql)? {
            // The numeric index yields both order and digits. A read view
            // pins that index. For a live cursor only the order is frozen.
            if cursor && !(scope == 0 && crate::db::writer::report::active()) {
                data.cells = Vec::new();
            }
            return Ok(data);
        }
        if std::env::var_os("KODEKS_TRACE_SQL_REQUEST").is_some_and(|v| v == "1") {
            eprintln!(
                "SQL statement DataBase({scope}): {}",
                sql.chars().take(2048).collect::<String>()
            );
        }
        let q = match super::sql::parse(sql) {
            Ok(q) => q,
            Err(error) => {
                let schema = self.shared_schema(scope)?;
                let join = super::sql_join::parse(sql, Some(&schema))?.ok_or(error)?;
                return join.execute(self, scope, sql, cursor);
            }
        };
        let mut data = self.query_plan(scope, &q)?;
        data.fulltext = self.fulltext_result(scope, sql)?;
        let schema = self.shared_schema(scope)?;
        let area = schema
            .area(&q.area)
            .ok_or_else(|| format!("SQL area {} absent from DataBase({scope})", q.area))?;
        data.area = Some(area.id);
        if !q.projection.has_fields() {
            return Ok(data);
        }
        let fields = q.fields(area)?;
        let oids = &data.oids;
        if std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1") {
            eprintln!(
                "KS SQL DataBase({scope}): area={}, rows={}, columns={}",
                q.area,
                oids.len(),
                fields.len()
            );
        }
        if cursor {
            return Ok(data);
        }
        if oids.len() > super::sql::MAX_SQL_ROWS {
            return Err("SQL row limit".into());
        }
        // Internal consumers (e.g. a join) request materialized columns.
        let mut cells = Vec::new();
        cells
            .try_reserve(oids.len())
            .map_err(|e| format!("SQL result allocation: {e}"))?;
        for oid in oids {
            crate::execution::check()?;
            let row = self.project_row(scope, *oid, area.id, &fields)?;
            cells.push(row);
        }
        data.cells = cells;
        Ok(data)
    }
}
