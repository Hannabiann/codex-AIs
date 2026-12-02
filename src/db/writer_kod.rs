//! The original KOD form replaces a same-name object. Publish its deletion and
//! the restored object together, so a failed import cannot lose the old object.
use super::*;

pub(crate) fn executable(area: u16) -> bool {
    matches!(area, 900 | 901 | 1002 | 1010)
}
/// Compile all executable source fields before touching the destination file.
/// A bytecode-only snapshot keeps its code; it must pass the structural decoder.
pub(crate) fn prepare(record: &Record) -> Result<Record, String> {
    if !executable(record.area) {
        return Ok(record.clone());
    }
    let attrs: &[u16] = match record.area {
        1002 => &[7],
        1010 => &[3],
        _ => &[3, 7],
    };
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
        if let Some(source) = sources.first() {
            let code = crate::ks::compiler::compile(&crate::db::decode(source))
                .map_err(|e| format!("KOD, атрибут {id}: {e}"))?;
            fields.retain(|f| f.compiled_code(id).is_none());
            fields.push(Field {
                id,
                wire_type: 8,
                value: Value::Binary {
                    data: code,
                    kind: Some(id),
                    file: None,
                },
            });
        } else {
            let codes: Vec<_> = fields
                .iter()
                .filter_map(|f| f.compiled_code(id))
                .collect();
            if codes.len() > 1 {
                return Err(format!("KOD: несколько программ KS в атрибуте {id}"));
            }
            if let Some(code) = codes.first() {
                crate::ks::compiled::validate(code)?;
            }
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

/// Native file wrapper used by mp_kodReadDocument (not a DB4 volume).
pub(crate) fn decode_file(bytes: &[u8]) -> Result<Record, String> {
    if bytes.get(..4) != Some(&123456789u32.to_le_bytes()) {
        return Err("Неверный заголовок KOD".into());
    }
    decode_snapshot(&bytes[4..])
}

pub(crate) fn decode_snapshot(bytes: &[u8]) -> Result<Record, String> {
    let id = bytes.get(..4).ok_or("Неполный файл KOD")?;
    let oid = u32::from_le_bytes(id.try_into().unwrap());
    let mut record = crate::db::fields::parse_record(&bytes[4..])
        .map_err(|e| format!("Неверный файл KOD: {e}"))?;
    if oid == 0
        || record.integer(1024) != Some(oid)
        || record
            .fields
            .iter()
            .filter(|f| f.id == 1024)
            .any(|f| f.wire_type != 5 || !matches!(f.value, Value::Integer(id) if id == oid))
    {
        return Err("KOD: внутренний номер не совпадает с записью".into());
    }
    encode_record(&record)?;
    let mut identity = false;
    record.fields = record
        .fields
        .iter()
        .filter(|f| {
            if f.id != 1024 {
                return true;
            }
            if identity {
                return false;
            }
            identity = true;
            true
        })
        .cloned()
        .collect::<Vec<_>>()
        .into();
    record.flags = 0; // Same editable snapshot as Document.ReadFromStream.
    canonicalize(&mut record);
    Ok(record)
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

pub(crate) fn import(path: &Path, record: &Record) -> Result<(), String> {
    let prepared = prepare(record)?;
    let record = &prepared;
    encode_record(record)?;
    let oid = record.integer(1024).ok_or("KOD identity missing")?;
    let name = record
        .string(1)
        .map(crate::db::decode)
        .unwrap_or_default()
        .to_lowercase();
    ensure_recovered(path)?;
    let _mutation = crate::execution::lock(&MUTATIONS)?;
    let _publication = crate::execution::Publication::enter()?;
    let started = std::time::Instant::now();
    let _lock = volume_lock(path)?;
    recover_locked(path)?;
    check_volume_budget(path)?;
    let old = std::sync::Arc::new(std::fs::read(path).map_err(|e| e.to_string())?);
    let mut reader = crate::db::mainkey::MainKey::from_image(old.clone())?;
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
    let mut same = Vec::new();
    for id in candidates {
        if record.area == 1002 && id != oid {
            continue;
        }
        let Some(entry) = reader.lookup(id)? else {
            continue;
        };
        if entry.block == u32::MAX {
            continue;
        }
        let current = reader.record(entry)?;
        if current.area == record.area && current.fields.iter().any(|f|
            f.id == 1 && matches!(&f.value, Value::String(b) if crate::db::decode(b).to_lowercase() == name)) {
            same.push(id);
        }
    }
    same.sort_unstable();
    same.dedup();
    if same.len() > 1 {
        return Err("В выбранном томе несколько объектов с таким наименованием".into());
    }
    let deletes = same
        .into_iter()
        .filter(|id| *id != oid)
        .map(|id| (id, false))
        .collect::<Vec<_>>();
    let bytes = std::sync::Arc::new(index_delta::candidate_from_image(
        path,
        &[record.clone()],
        &deletes,
        old.clone(),
    )?);
    let mut check = crate::db::mainkey::MainKey::from_image(bytes.clone())?;
    let entry = check.lookup(oid)?.ok_or("KOD transaction object missing")?;
    if check.record(entry)? != *record {
        return Err("KOD transaction verification failed".into());
    }
    for (id, _) in deletes {
        if check.lookup(id)?.is_some() {
            return Err("KOD transaction replacement failed".into());
        }
    }
    publish_checked(path, old, bytes, started)
}

/// The mgmt package loader replaces by OID, unlike the classic single-file
/// form. Many documents in a case have the same name and must remain distinct.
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
    if current.as_ref() == Some(record) {
        return Ok(());
    }
    commit(path, record, current.as_ref())
}

/// Maintenance can use a normal writable overlay when a historical work volume
/// needs unsupported full-text index rewrites. Never bypass the writer guards.
pub(crate) fn supports_case_target(path: &Path) -> Result<bool, String> {
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > 256 * 1024 * 1024 {
        return Ok(false);
    }
    ensure_recovered(path)?;
    let _read = open_guard()?;
    let index = crate::db::mainkey::MainKey::open(path)?;
    let (header, directory) = index.writer_parts();
    if u16at(&header, 5) == 0x612 {
        return Ok(false);
    }
    let schema = crate::db::schema::Schema::read(path)?;
    for item in directory.chunks_exact(10) {
        if u32at(item, 2) == 0 {
            continue;
        }
        let (area, attr) = (u16at(item, 6), u16at(item, 8));
        if (area, attr) == (65535, 2)
            || schema
                .areas
                .get(&area)
                .and_then(|a| a.fields.get(&attr))
                .is_some_and(|f| f.kind == 4)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source_record(area: u16, id: u16, source: &str) -> Record {
        Record {
            area,
            flags: 0,
            fields: vec![
                Field {
                    id: 1,
                    wire_type: 2,
                    value: Value::String(b"Own test form".to_vec()),
                },
                Field {
                    id: 1024,
                    wire_type: 5,
                    value: Value::Integer(934900123),
                },
                Field {
                    id,
                    wire_type: 4,
                    value: plain_text(source.as_bytes().to_vec()).unwrap(),
                },
            ]
            .into(),
        }
    }
    #[test]
    fn executable_kod_compiles_before_publication_and_is_idempotent() {
        for (area, id) in [(900, 3), (900, 7), (901, 3), (1002, 7), (1010, 3)] {
            let original = source_record(
                area,
                id,
                "function f(a){return a*2;}Output().PrintS(f(21));",
            );
            let prepared = prepare(&original).unwrap();
            assert_eq!(original.fields.len(), 3);
            assert_eq!(prepared, prepare(&prepared).unwrap());
            let code = prepared
                .fields
                .iter()
                .find_map(|f| match &f.value {
                    Value::Binary {
                        data,
                        kind: Some(k),
                        ..
                    } if f.id == id && *k==id => Some(data),
                    _ => None,
                })
                .unwrap();
            let ast = crate::ks::compiled::parse(code).unwrap();
            assert_eq!(
                crate::ks::runtime::Runtime::new("/test").run(&ast).unwrap(),
                "42"
            );
        }
    }
    #[test]
    fn invalid_source_cannot_fall_back_to_stale_code() {
        let mut record = source_record(1002, 7, "function broken( {");
        let mut fields = record.fields.to_vec();
        fields.push(Field {
            id: 7,
            wire_type: 8,
            value: Value::Binary {
                data: crate::ks::compiler::compile("Output().PrintS(1);").unwrap(),
                kind: Some(7),
                file: None,
            },
        });
        record.fields = fields.into();
        assert!(prepare(&record).is_err());
    }
    #[test]
    fn bytecode_only_kod_validates_and_preserves_bytes() {
        let original = prepare(&source_record(
            1002,
            7,
            "try{throw 'x';}catch(e){Output().PrintS(e);}",
        ))
        .unwrap();
        let mut record = original.clone();
        record.fields = record
            .fields
            .iter()
            .filter(|f| f.wire_type != 4)
            .cloned()
            .collect::<Vec<_>>()
            .into();
        assert_eq!(prepare(&record).unwrap(), record);
        let mut fields = record.fields.to_vec();
        let field = fields.iter_mut().find(|f| f.wire_type == 8).unwrap();
        if let Value::Binary { data, .. } = &mut field.value {
            data.truncate(data.len() - 8);
        }
        record.fields = fields.into();
        assert!(prepare(&record).is_err());
    }
    #[test]
    fn ordinary_kod_text_is_not_executable() {
        let record = source_record(7341, 7, "This is document text, not valid KS.");
        assert_eq!(prepare(&record).unwrap(), record);
    }
    #[test]
    fn legacy_bytecode_is_validated_and_replaced_when_source_is_compiled() {
        let mut record = source_record(901, 3, "Output().PrintS('new');");
        let mut fields = record.fields.to_vec();
        fields.push(Field { id: 3, wire_type: 8, value: Value::Binary {
            data: crate::ks::compiler::compile("Output().PrintS('old');").unwrap(),
            kind: Some(0), file: Some(crate::db::fields::FileMetadata {
                timestamp: 0, source: vec![], name: vec![] }) } });
        record.fields = fields.into();
        let prepared = prepare(&record).unwrap();
        assert_eq!(prepared.fields.iter().filter(|f| f.compiled_code(3).is_some()).count(), 1);
        assert_eq!(crate::ks::runtime::Runtime::new("/test").run(
            &crate::ks::compiled::parse(prepared.code().unwrap()).unwrap()).unwrap(), "new");
        let mut fields = record.fields.to_vec();
        fields.retain(|f| f.wire_type != 4);
        record.fields = fields.clone().into();
        assert_eq!(prepare(&record).unwrap().fields, record.fields);
        if let Value::Binary { data, .. } = &mut fields.last_mut().unwrap().value { data.truncate(7); }
        record.fields = fields.into();
        assert!(prepare(&record).is_err());
    }
}
