//! Native KOD snapshots: decode without writes, publish through one DB4 transaction.
use super::{document_write::Draft, Fault, Runtime, Value};

impl Runtime<'_> {
    pub(crate) fn kod_link_exists(&self, oid: u32) -> Result<bool, String> {
        self.dbhost
            .as_ref()
            .ok_or("Database missing")?
            .borrow()
            .metadata(0, oid)
            .map(|r| r.is_some())
    }
    pub(crate) fn kod_target(
        &self,
        name: &str,
        records: &[crate::db::fields::Record],
    ) -> Result<std::path::PathBuf, String> {
        let host = self.dbhost.as_ref().ok_or("Database missing")?.borrow();
        let volume = host
            .volumes(0)?
            .into_iter()
            .find(|v| v.name == name)
            .ok_or("Выбранный том не подключён")?
            .id;
        let path = host.kod_target_path(0, volume)?;
        let schema = host.volume_schema(0, volume)?;
        for record in records {
            // KOD code restoration has its own administrator gate. Keep
            // unrelated configuration and participant editors excluded.
            if matches!(
                record.area,
                5 | 8 | 1003 | 7410 | 7411 | 7412
            ) {
                return Err(format!(
                    "Область {} недоступна для пакетного восстановления",
                    record.area
                ));
            }
            crate::db::writer::kod::check_schema(record, &schema, None)?;
        }
        Ok(path)
    }
    pub(super) fn record_text_length(record: &crate::db::fields::Record) -> Result<Value, Fault> {
        let mut length = 0usize;
        for field in record.fields.iter().filter(|f| f.wire_type == 4) {
            length = length.checked_add(crate::document::bytes(field)?.len()).ok_or("Text too long")?;
        }
        Ok(Value::numeric(length as f64))
    }
    pub(super) fn save_kod_document(
        &self, oid: u32, record: &crate::db::fields::Record, args: &[Value],
    ) -> Result<Value, Fault> {
        let payload = if oid == 0 && record.fields.is_empty() {
            let mut bytes = record.area.to_le_bytes().to_vec();
            bytes.extend([0u8; 4]);
            bytes
        } else {
            crate::db::writer::encode_stream_record(record)?
        };
        self.save_kod_frame(oid, &payload, args)
    }

    pub(super) fn save_kod_frame(
        &self, oid: u32, payload: &[u8], args: &[Value],
    ) -> Result<Value, Fault> {
        use std::io::Write;
        // SaveTo writes one record, without the optional KOD file signature.
        let mut bytes = Vec::with_capacity(4 + payload.len());
        bytes.extend(oid.to_le_bytes());
        bytes.extend_from_slice(payload);
        match args.first() {
            Some(Value::LogFile(file)) => {
                let _guard = file.lock_log()?;
                let mut handle = file.file.borrow_mut();
                let file = handle.as_mut().ok_or("file closed")?;
                file.write_all(&bytes)
                    .and_then(|_| file.sync_all())
                    .map_err(|e| e.to_string())?;
            }
            Some(Value::ReadStream(target)) => {
                let package = self.package_stream(target);
                let mut target = target.borrow_mut();
                if !(target.native_memory || target.virtual_text) || target.closed {
                    return Err(Fault::api(7002, "Expected writable stream"));
                }
                if package {
                    if target.position != 4 || target.data.as_slice() != 123456789u32.to_le_bytes()
                        || bytes.len() > 64 * 1024 * 1024 - 4 {
                        return Err(Fault::api(650, "Invalid KOD package stream"));
                    }
                    target.data.extend_from_slice(&bytes);
                    target.position = target.data.len();
                } else {
                    target.insert_text(&bytes)?;
                }
            }
            _ => return Err(Fault::api(7002, "Expected writable stream")),
        }
        Ok(Value::Bool(true))
    }

    pub(super) fn read_rtf_document(&self, args: &[Value]) -> Result<Value, Fault> {
        use std::io::Read;
        let [source] = args else { return Err(Fault::api(7002,"Expected one RTF stream")); };
        let draft = match source {
            Value::LogFile(file) => {
                let _guard = file.lock_log()?;
                let mut f = file.file.borrow_mut();
                let f = f.as_mut().ok_or_else(|| Fault::api(650,"Closed file"))?;
                let mut bytes = Vec::new();
                f.take(64 * 1024 * 1024 + 1).read_to_end(&mut bytes)
                    .map_err(|e| Fault::api(650, e.to_string()))?;
                Draft::rtf(&bytes)?
            }
            _ => {
                let stream = match source {
                    Value::ReadStream(stream) => stream.clone(),
                    Value::File(f) => {
                        let meta = std::fs::metadata(&f.path).map_err(|e| Fault::api(650,e.to_string()))?;
                        f.input(&meta)?
                    }
                    _ => return Err(Fault::api(7002,"Expected an RTF stream")),
                };
                let mut state = stream.borrow_mut();
                if state.closed { return Err(Fault::api(650, "Closed stream")); }
                let bytes = state.data.get(state.position..).ok_or_else(|| Fault::api(650,"Stream position"))?;
                let parsed = Draft::rtf(bytes)?;
                state.position = state.data.len();
                parsed
            }
        };
        Ok(Value::EditDocument(draft.handle()))
    }
    pub(super) fn read_kod_document(&mut self, args: &[Value]) -> Result<Value, Fault> {
        use crate::db::writer::kod;
        use std::io::{Read, Seek};

        let decode = |bytes: &[u8]| kod::stream_record(bytes)
            .map_err(|message| Fault::api(650, &message));
        let record = match args {
            [Value::LogFile(file)] => {
                let _guard = file.lock_log()?;
                let mut handle = file.file.borrow_mut();
                let file = handle.as_mut().ok_or("file closed")?;
                let at = file.stream_position().map_err(|e| e.to_string())?;
                let mut data = Vec::new();
                let read = file.take(crate::http_form::MAX_UPLOAD_BODY as u64).read_to_end(&mut data);
                let result = read.map_err(|e| Fault::Host(e.to_string())).and_then(|_| decode(&data));
                let used = result.as_ref().map_or(0, |(_, n)| *n);
                file.seek(std::io::SeekFrom::Start(at + used as u64)).map_err(|e| e.to_string())?;
                result?.0
            }
            [source] => {
                let (stream, file) = match source {
                    Value::ReadStream(s) => (s.clone(), false),
                    Value::File(f) => {
                        let meta = std::fs::metadata(&f.path).map_err(|e| e.to_string())?;
                        (f.input(&meta)?, true)
                    }
                    _ => return Err(Fault::api(7002, "Expected readable stream")),
                };
                let mut s = stream.borrow_mut();
                if s.closed { return Err(Fault::api(650, "Stream is closed")); }
                let bytes = s.data.get(s.position..).ok_or("KOD stream position")?;
                let (record, used) = if file || s.native_memory || s.virtual_text {
                    decode(bytes)?
                } else {
                    // An uploaded .kod is a single object, not a sequence.
                    // Keep the original complete-frame and identity checks.
                    (kod::decode_snapshot(bytes)?, bytes.len())
                };
                s.position += used;
                record
            }
            _ => return Err(Fault::api(7002, "Expected one readable stream")),
        };
        let mut draft = Draft::new(0, Some(record));
        draft.imported = true;
        self.kod_snapshot_loaded = true;
        Ok(Value::EditDocument(draft.handle()))
    }
}
