//! KOD decoding, executable preparation and atomic batch restoration.
use super::*;

pub(crate) fn executable(area: u16) -> bool {
    matches!(area, 900 | 901 | 1002 | 1010)
}

// A registry definition can carry compiled code in a text attribute while
// keeping its ordinary word-index profile. Leave its XML, HTML and CSS alone.
pub(crate) fn program_fields(area: u16) -> &'static [u16] {
    match area {
        900 | 901 => &[3, 7],
        1002 => &[7],
        1010 => &[3],
        6350 => &[6, 9], // sorter, helper functions
        6351 => &[9],    // cell value
        _ => &[],
    }
}

pub(crate) fn has_programs(area: u16) -> bool {
    !program_fields(area).is_empty()
}

/// Both upload forms use the same wire format. Only the classic KS importer
/// may also resolve ordinary inherited fields through the shared catalog.
pub(crate) fn check_schema(
    record: &Record,
    target: &crate::db::schema::Schema,
    inherited: Option<&crate::db::schema::Schema>,
) -> Result<(), String> {
    let area = target
        .areas
        .get(&record.area)
        .ok_or("Область объекта отсутствует в выбранном томе")?;
    let inherited = inherited.and_then(|schema| schema.areas.get(&record.area));
    for field in record.fields.iter() {
        if matches!(field.id, 1024 | 1100) && field.wire_type == 5 {
            continue;
        }
        let local = area.fields.get(&field.id);
        if local.is_some_and(|f| f.kind == 4)
            && program_fields(record.area).contains(&field.id)
            && field.compiled_code(field.id).is_some()
        {
            continue;
        }
        if !local
            .or_else(|| inherited.and_then(|a| a.fields.get(&field.id)))
            .is_some_and(|f| f.kind == field.wire_type)
        {
            return Err(format!(
                "KOD: атрибут {} типа {} не соответствует структуре тома",
                field.id, field.wire_type
            ));
        }
    }
    Ok(())
}

fn verify_registry_programs(record: &Record) -> Result<(), String> {
    for &id in program_fields(record.area) {
        let mut sources = 0;
        let mut programs = 0;
        for field in record.fields.iter().filter(|f| f.id == id) {
            if field.wire_type == 4 {
                sources += 1;
            } else {
                let code = field.compiled_code(id).ok_or_else(|| {
                    format!("KOD: неверный тип программы реестра в атрибуте {id}")
                })?;
                programs += 1;
                crate::ks::compiled::validate(code)
                    .map_err(|e| format!("KOD, программа реестра, атрибут {id}: {e}"))?;
            }
        }
        if sources > 1 || programs > 1 {
            return Err(format!(
                "KOD: неоднозначная программа реестра в атрибуте {id}"
            ));
        }
    }
    Ok(())
}

/// An exported object may contain both an editor buffer and a saved program.
/// Keep the saved program. Only an explicit Document.Compile on that attribute
/// (e.g. Compile(7) in the classic form) replaces it. Prepare text-only imports
/// before touching the destination file.
pub(crate) fn prepare(record: &Record) -> Result<Record, String> {
    if !executable(record.area) {
        // Restore registry snapshots verbatim. Some cells have inactive source
        // without code, others depend on the exact program saved by the editor.
        verify_registry_programs(record)?;
        return Ok(record.clone());
    }
    let attrs = program_fields(record.area);
    let mut fields = record.fields.to_vec();
    for &id in attrs {
        let sources: Vec<_> = fields
            .iter()
            .filter_map(|f| match &f.value {
                Value::Text(s) | Value::TextWithMetadata { data: s, .. } if f.id == id => {
                    Some(s.clone())
                }
                _ => None,
            })
            .collect();
        if sources.len() > 1 {
            return Err(format!(
                "KOD: несколько исходных текстов KS в атрибуте {id}"
            ));
        }
        let mut programs = fields.iter().filter_map(|f| f.compiled_code(id));
        if let Some(code) = programs.next() {
            if programs.next().is_some() {
                return Err(format!("KOD: несколько программ KS в атрибуте {id}"));
            }
            crate::ks::compiled::validate(code)
                .map_err(|e| format!("KOD, атрибут {id}: {e}"))?;
        } else if let Some(source) = sources.first() {
            let code = crate::ks::compiler::compile(&crate::db::decode(source))
                .map_err(|e| format!("KOD, атрибут {id}: {e}"))?;
            fields.push(Field {
                id,
                wire_type: 8,
                value: Value::Binary {
                    data: code,
                    kind: Some(id),
                    file: None,
                },
            });
        }
    }
    // A structural form without a script is valid too; native Compile is a no-op.
    let mut result = Record {
        area: record.area,
        flags: record.flags,
        fields: fields.into(),
    };
    canonicalize(&mut result);
    encode_record(&result)?;
    Ok(result)
}

const KOD_MAGIC: [u8; 4] = 123456789u32.to_le_bytes();

/// A file contains one native Document.SaveTo snapshot after the KOD marker.
pub(crate) fn encode_file(record: &Record) -> Result<Vec<u8>, String> {
    let oid = record
        .integer(1024)
        .filter(|id| *id != 0)
        .ok_or("KOD identity missing")?;
    let payload = encode_record(record)?;
    let mut bytes = Vec::with_capacity(8 + payload.len());
    bytes.extend(KOD_MAGIC);
    bytes.extend(oid.to_le_bytes());
    bytes.extend(payload);
    Ok(bytes)
}

/// Export one object from an offline volume. No KS is compiled or run here.
/// Check the same import path as the restore preview before creating the file.
pub(crate) fn export_file(volume: &Path, oid: u32, output: &Path) -> Result<usize, String> {
    if !output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("kod"))
    {
        return Err("The output file must have a .kod extension".into());
    }
    // MainKey::open may perform journal recovery. For this read-only tool keep
    // the file open for reading and leave recovery to an explicit command.
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let file = options.open(volume).map_err(|e| e.to_string())?;
    if journal::exists(volume)? {
        return Err("DB40 journal present; recover the offline database first".into());
    }
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut index = crate::db::mainkey::MainKey::initialize(Some(file), size, Default::default())?;
    let entry = index
        .lookup_including_deleted(oid)?
        .filter(|e| e.block != u32::MAX)
        .ok_or("OID absent or deleted")?;
    let mut record = index.record(entry)?;
    normalize_identity(&mut record, oid)?;
    let bytes = encode_file(&record)?;
    canonicalize(&mut record);
    if decode_file(&bytes)? != record {
        return Err("KOD export would change the object".into());
    }
    let mut file = std::fs::File::create_new(output).map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(bytes.len())
}

/// Native file wrapper used by mp_kodReadDocument (not a DB4 volume).
pub(crate) fn decode_file(bytes: &[u8]) -> Result<Record, String> {
    if bytes.get(..4) != Some(&KOD_MAGIC) {
        return Err("Неверный заголовок KOD".into());
    }
    decode_snapshot(&bytes[4..])
}

pub(crate) fn decode_snapshot(bytes: &[u8]) -> Result<Record, String> {
    let id = bytes.get(..4).ok_or("Неполный файл KOD")?;
    let oid = u32::from_le_bytes(id.try_into().unwrap());
    let mut record = crate::db::fields::parse_record(&bytes[4..])
        .map_err(|e| format!("Неверный файл KOD: {e}"))?;
    normalize_identity(&mut record, oid)?;
    encode_record(&record)?;
    canonicalize(&mut record);
    Ok(record)
}

/// Read one object from a KS stream. An unsaved draft can have no OID or
/// fields. Such frames are not accepted by the persistent .kod importer.
pub(crate) fn stream_record(bytes: &[u8]) -> Result<(Record, usize), String> {
    let header = bytes.get(..10).ok_or("Incomplete object in KS stream")?;
    let oid = u32::from_le_bytes(header[..4].try_into().unwrap());
    if oid == 0 && header[6..10] == [0; 4] {
        let area = u16::from_le_bytes(header[4..6].try_into().unwrap());
        return Ok((Record { area, flags: 0, fields: Default::default() }, 10));
    }
    let (record, used) = crate::db::fields::parse_record_prefix(&bytes[4..])
        .map_err(|e| e.to_string())?;
    encode_record(&record)?;
    if record.fields.iter().any(|f| f.id == 1024 &&
        (oid == 0 || f.wire_type != 5 || !matches!(f.value, Value::Integer(id) if id == oid))) {
        return Err("Invalid object identity in KS stream".into());
    }
    let mut record = record;
    if oid != 0 {
        // Native ReadFromStream also materializes the OID from the frame
        // header. Re-serializing the transient document preserves this link.
        if record.fields.len() >= u16::MAX as usize {
            return Err("KS stream field count limit".into());
        }
        std::sync::Arc::make_mut(&mut record.fields).push(Field {
            id: 1024, wire_type: 5, value: Value::Integer(oid),
        });
        canonicalize(&mut record);
    }
    Ok((record, used + 4))
}

// A native import can append another copy of the object's own number. Keep
// exactly one when moving it again, without removing repeated application links.
pub(crate) fn normalize_identity(record: &mut Record, oid: u32) -> Result<(), String> {
    let mut first = None;
    let mut duplicates = 0;
    for (i, field) in record
        .fields
        .iter()
        .enumerate()
        .filter(|(_, f)| f.id == 1024)
    {
        if field.wire_type != 5 || !matches!(field.value, Value::Integer(id) if id == oid) {
            return Err("KOD: внутренний номер не совпадает с записью".into());
        }
        if first.is_none() {
            first = Some(i);
        } else {
            duplicates += 1;
        }
    }
    if oid == 0 || first.is_none() {
        return Err("KOD: внутренний номер не совпадает с записью".into());
    }
    if duplicates == 0 {
        return Ok(());
    }
    // Reject a malformed wire header before changing the scalar count.
    encode_record(record)?;
    record.fields = record
        .fields
        .iter()
        .enumerate()
        .filter(|(index, f)| Some(*index) == first || f.id != 1024)
        .map(|(_, f)| f.clone())
        .collect::<Vec<_>>()
        .into();
    record.flags -= duplicates as u16;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Conflict {
    pub current: Option<Record>,
    pub deleted: bool,
    pub names: Vec<Record>,
}
impl Conflict {
    pub fn exists(&self) -> bool {
        self.current.is_some() || !self.names.is_empty()
    }
    pub fn identical(&self, record: &Record) -> bool {
        self.current.as_ref() == Some(record)
            && self
                .names
                .iter()
                .all(|r| r.integer(1024) == record.integer(1024))
    }
}

fn inspect(reader: &mut crate::db::mainkey::MainKey, record: &Record) -> Result<Conflict, String> {
    let oid = record.integer(1024).ok_or("KOD identity missing")?;
    let entry = reader.lookup_including_deleted(oid)?;
    let deleted = entry.is_some_and(|e| e.block == u32::MAX);
    let current = entry
        .filter(|e| e.block != u32::MAX)
        .map(|e| reader.record(e))
        .transpose()?;
    let name = record
        .string(1)
        .map(crate::db::decode)
        .unwrap_or_default()
        .to_lowercase();
    let candidates = if reader.has_field_index(record.area, 1) {
        reader.text_candidates(record.area, 1, |b| {
            crate::db::decode(b).to_lowercase() == name
        })?
    } else {
        reader
            .entries(usize::MAX)?
            .into_iter()
            .filter(|e| e.block != u32::MAX)
            .map(|e| e.oid)
            .collect()
    };
    let mut ids = candidates;
    ids.sort_unstable();
    ids.dedup();
    let mut names = Vec::new();
    for id in ids {
        if record.area == 1002 && id != oid {
            continue;
        }
        crate::execution::check()?;
        let Some(entry) = reader.lookup(id)? else {
            continue;
        };
        if entry.block == u32::MAX {
            continue;
        }
        let value = reader.record(entry)?;
        if value.area == record.area && value.fields.iter().any(|f| f.id == 1 && matches!(&f.value, Value::String(b) if crate::db::decode(b).to_lowercase() == name)) { names.push(value); }
    }
    Ok(Conflict {
        current,
        deleted,
        names,
    })
}

pub(crate) fn preview(path: &Path, records: &[Record]) -> Result<Vec<Conflict>, String> {
    ensure_recovered(path)?;
    let mut reader = crate::db::mainkey::MainKey::open(path)?;
    records.iter().map(|r| inspect(&mut reader, r)).collect()
}

/// A batch targets one volume. All conflicts are checked under the same writer
/// lock and all selected records are published by one existing undo/redo journal.
pub(crate) fn import_batch(
    path: &Path,
    records: &[Record],
    expected: &[Conflict],
    replace: bool,
) -> Result<(), String> {
    if records.is_empty() || records.len() != expected.len() {
        return Err("Пустой или неполный план восстановления".into());
    }
    let mut identities = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for r in records {
        encode_record(r)?;
        if prepare(r)? != *r {
            return Err("KOD: исполняемый объект не подготовлен к записи".into());
        }
        if !identities.insert(r.integer(1024).ok_or("KOD identity missing")?)
            || !names.insert((
                r.area,
                if r.area == 1002 {
                    r.integer(1024).unwrap().to_string()
                } else {
                    r.string(1)
                        .map(crate::db::decode)
                        .unwrap_or_default()
                        .to_lowercase()
                },
            ))
        {
            return Err("В выбранных файлах повторяется номер или наименование объекта".into());
        }
    }
    ensure_recovered(path)?;
    let _mutation = crate::execution::lock(&MUTATIONS)?;
    let _publication = crate::execution::Publication::enter()?;
    let started = std::time::Instant::now();
    let _lock = volume_lock(path)?;
    recover_locked(path)?;
    check_volume_budget(path)?;
    let old = std::sync::Arc::new(std::fs::read(path).map_err(|e| e.to_string())?);
    let mut reader = crate::db::mainkey::MainKey::from_image(old.clone())?;
    let mut deletes = std::collections::BTreeSet::new();
    for (record, expected) in records.iter().zip(expected) {
        let state = inspect(&mut reader, record)?;
        if &state != expected {
            return Err(
                "База изменилась после просмотра. Сформируйте предварительный список заново."
                    .into(),
            );
        }
        if state.names.len() > 1 {
            return Err("В выбранном томе несколько объектов с таким наименованием".into());
        }
        if !replace && state.exists() {
            return Err("Для существующих объектов требуется разрешить замену".into());
        }
        for r in state.names {
            let id = r.integer(1024).ok_or("Stored identity missing")?;
            if Some(id) != record.integer(1024) {
                if identities.contains(&id) {
                    return Err("Замена по имени удалит другой объект выбранного пакета".into());
                }
                deletes.insert((id, false));
            }
        }
    }
    let deletes: Vec<_> = deletes.into_iter().collect();
    let bytes = std::sync::Arc::new(index_delta::candidate_from_image(
        path,
        records,
        &deletes,
        old.clone(),
    )?);
    let mut check = crate::db::mainkey::MainKey::from_image(bytes.clone())?;
    for record in records {
        let entry = check
            .lookup(record.integer(1024).unwrap())?
            .ok_or("KOD transaction object missing")?;
        if check.record(entry)? != *record {
            return Err("KOD transaction verification failed".into());
        }
    }
    for (id, _) in deletes {
        if check.lookup(id)?.is_some() {
            return Err("KOD transaction replacement failed".into());
        }
    }
    publish_checked(path, old, bytes, started)
}

/// Write one OID in a selected volume. Name-based replacement, if required,
/// is performed by the calling script inside the request transaction.
pub(crate) fn import_by_oid(path: &Path, record: &Record) -> Result<(), String> {
    let oid = record.integer(1024).ok_or("KOD identity missing")?;
    ensure_recovered(path)?;
    let current = {
        let _read = open_guard()?;
        let mut reader = crate::db::mainkey::MainKey::open(path)?;
        match reader.lookup(oid)? {
            Some(entry) if entry.block != u32::MAX => Some(reader.record(entry)?),
            _ => None,
        }
    };
    // An explicit KS Write advances the MainKey generation even if the
    // payload is unchanged. Executable records may also need reindexing.
    commit(path, record, current.as_ref())
}

/// Preflight the volume selected by the script. A word or text index
/// belonging to an unrelated area does not disqualify the whole volume.
pub(crate) struct CaseTarget {
    dictionary: bool,
    indexed: std::collections::HashSet<(u16, u16)>,
}
impl CaseTarget {
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > 256 * 1024 * 1024 {
            return Err("DB40 case target exceeds 256 MiB".into());
        }
        ensure_recovered(path)?;
        let _read = open_guard()?;
        let index = crate::db::mainkey::MainKey::open(path)?;
        let (header, directory) = index.writer_parts();
        if u16at(&header, 5) == 0x612 {
            return Err("Legacy DB40 case target".into());
        }
        let indexed = directory.chunks_exact(10)
            .filter(|item| u32at(item, 2) != 0)
            .map(|item| (u16at(item, 6), u16at(item, 8)))
            .collect::<std::collections::HashSet<_>>();
        Ok(Self { dictionary: indexed.contains(&(65535, 2)), indexed })
    }
    pub(crate) fn check(&self, record: &Record, schema: &crate::db::schema::Schema) -> Result<(), String> {
        let area = schema.areas.get(&record.area).ok_or("DB40 target area missing")?;
        if self.dictionary {
            super::user_index::title(record, schema)?;
        }
        if area.fields.values().any(|f| f.kind == 4 && self.indexed.contains(&(record.area, f.id))) {
            return Err("DB40 populated CTF index rewrite is not implemented".into());
        }
        Ok(())
    }
}
