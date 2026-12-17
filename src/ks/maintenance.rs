//! Portable KOD packages for the stored maintenance form. No shell or SMTP.
use super::{Fault, Runtime, Value};
use crate::db::writer;
use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

const MAX_RECORD: u64 = 64 * 1024 * 1024;
const MAX_PACKAGE: u64 = 2 * 1024 * 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);

fn read_entry<R: Read + ?Sized>(entry: &mut zip::read::ZipFile<'_, R>) -> Result<Vec<u8>, String> {
    crate::execution::check()?;
    let name = entry.name().map_err(|e| format!("ZIP: {e}"))?;
    if entry.enclosed_name().is_none()
        || name
            .replace('\\', "/")
            .split('/')
            .any(|s| s == ".." || s.contains(':'))
        || entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 != 0 && mode & 0o170000 != 0o100000)
        || !name.to_ascii_lowercase().ends_with(".kod")
    {
        return Err(
            "ZIP должен содержать только обычные файлы .kod с относительными именами".into(),
        );
    }
    if entry.size() > MAX_RECORD {
        return Err("Файл KOD в ZIP превышает 64 МиБ".into());
    }
    let mut bytes = Vec::with_capacity(entry.size().min(65536) as usize);
    let mut chunk = [0u8; 65536];
    loop {
        crate::execution::check()?;
        let n = entry.read(&mut chunk).map_err(|e| format!("ZIP: {e}"))?;
        if n == 0 {
            break;
        }
        if bytes.len() as u64 + n as u64 > MAX_RECORD {
            return Err("Файл KOD в ZIP превышает 64 МиБ".into());
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    if bytes.len() as u64 != entry.size() {return Err("ZIP: несоответствие длины записи".into());}
    Ok(bytes)
}

fn upload_root(data: &Path) -> Result<PathBuf, String> {
    let root = data.canonicalize().map_err(|e| e.to_string())?;
    let output = root.join("Upload");
    match std::fs::symlink_metadata(&output) {
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(&output).map_err(|e| e.to_string())?;
        }
        Err(e) => return Err(e.to_string()),
    }
    let output = output.canonicalize().map_err(|e| e.to_string())?;
    if output.parent() != Some(root.as_path()) || !output.is_dir() {
        return Err("Upload должен находиться непосредственно в каталоге базы".into());
    }
    Ok(output)
}

/// Request-local directory of KOD streams. The script owns the queries,
/// iteration order and file names. No child process or plaintext directory
/// is needed. A partially written package is never visible as a ZIP.
pub(super) struct Export {
    archive: Option<ZipWriter<File>>,
    temporary: PathBuf,
    folder: String,
    first: u32,
    seen: HashSet<u32>,
    total: u64,
    pending: Option<(String, u32, std::rc::Rc<super::InputStream>)>,
}

impl Drop for Export {
    fn drop(&mut self) {
        self.archive.take();
        let _ = std::fs::remove_file(&self.temporary);
    }
}

fn decimal(s: &str) -> Option<u32> {
    let n = s.parse::<u32>().ok()?;
    (n > 0 && n.to_string() == s).then_some(n)
}

fn entry_oid(leaf: &str) -> Option<u32> {
    let mut parts = leaf.strip_suffix(".kod")?.split('_');
    let kind = parts.next()?;
    if kind.is_empty() || kind.len() > 48 || !kind.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let id = decimal(parts.next()?)?;
    if let Some(index) = parts.next() { decimal(index)?; }
    parts.next().is_none().then_some(id)
}

impl Export {
    fn start(root: &Path, folder: &str, first: u32) -> Result<Self, Fault> {
        if folder.trim().is_empty() || folder.len() > 240
            || folder.ends_with(['.', ' ']) || folder.contains([':', '*', '?', '"', '<', '>', '|'])
            || folder.chars().any(char::is_control) {
            return Err("Invalid package directory".into());
        }
        let directory = upload_root(root)?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?.as_nanos();
        let temporary = directory.join(format!("case-{first}-{stamp}-{}.part",
            SERIAL.fetch_add(1, Ordering::Relaxed)));
        let file = File::create_new(&temporary).map_err(|e| e.to_string())?;
        Ok(Self {
            archive: Some(ZipWriter::new(file)), temporary, folder: folder.to_owned(),
            first, seen: HashSet::new(), total: 0, pending: None,
        })
    }

    fn flush_entry(&mut self) -> Result<(), Fault> {
        if let Some((leaf, oid, input)) = self.pending.as_ref() {
            crate::execution::check()?;
            let stream = input.borrow();
            let data = stream.data.as_slice();
            if data.len() < 14 || data[..4] != 123456789u32.to_le_bytes()
                || data[4..8] != oid.to_le_bytes() || data.len() as u64 > MAX_RECORD {
                return Err("Incomplete KOD stream or incorrect object number".into());
            }
            if !self.seen.contains(oid) {
                let size = data.len() as u64;
                if size > MAX_PACKAGE - self.total {
                    return Err("Package exceeds the import limit".into());
                }
                let zip = self.archive.as_mut().ok_or("Package already finalized")?;
                let options = SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                zip.start_file(format!("{}/{leaf}", self.folder), options)
                    .map_err(|e| e.to_string())?;
                for chunk in data.chunks(65536) {
                    crate::execution::check()?;
                    zip.write_all(chunk).map_err(|e| e.to_string())?;
                }
                self.total += size;
                self.seen.insert(*oid);
            }
        }
        self.pending = None;
        Ok(())
    }

    fn finish(mut self, name: &str) -> Result<(), Fault> {
        self.flush_entry()?;
        let file = self.archive.take().ok_or("Package already finalized")?
            .finish().map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        crate::execution::check()?;
        // A hard link publishes the complete file only if the target is new.
        // Drop removes our staging name on either success or failure.
        let target = self.temporary.with_file_name(name);
        std::fs::hard_link(&self.temporary, &target).map_err(|e| e.to_string())?;
        Ok(())
    }
}

impl Runtime<'_> {
    pub(super) fn package_entry(&self, root: &Path, name: &str) -> Result<Option<Value>, Fault> {
        if !self.maintenance_allowed { return Ok(None); }
        let name = name.replace('\\', "/");
        let Some(rest) = name.strip_prefix("Upload/") else { return Ok(None); };
        let (folder, leaf) = rest.split_once('/').ok_or("Missing package directory")?;
        let oid = entry_oid(leaf).ok_or("Invalid KOD filename")?;
        let mut state = self.maintenance_upload.borrow_mut();
        if state.is_none() { *state = Some(Export::start(root, folder, oid)?); }
        let zip = state.as_mut().ok_or("Package missing")?;
        if zip.folder != folder { return Err("Mixed package directories".into()); }
        zip.flush_entry()?;
        let Value::ReadStream(input) = super::InputStream::value(&[]) else { unreachable!() };
        input.borrow_mut().native_memory = true;
        zip.pending = Some((leaf.to_owned(), oid, input.clone()));
        Ok(Some(Value::ReadStream(input)))
    }

    pub(super) fn package_stream(&self, stream: &std::rc::Rc<super::InputStream>) -> bool {
        self.maintenance_allowed && self.maintenance_upload.borrow().as_ref()
            .and_then(|e| e.pending.as_ref()).is_some_and(|(_, _, s)| std::rc::Rc::ptr_eq(s, stream))
    }

    pub(super) fn finish_package(&self, words: &[String]) -> Result<Value, Fault> {
        let [program, action, target, source] = words else {
            return Err("Expected local ZIP operation".into());
        };
        let state = self.maintenance_upload.borrow_mut().take().ok_or("Package missing")?;
        let target = target.replace('\\', "/");
        let leaf = target.strip_prefix("Upload/").ok_or("Invalid ZIP destination")?;
        let stamp = leaf.strip_prefix(&format!("case-{}-", state.first))
            .and_then(|s| s.strip_suffix(".zip")).ok_or("Invalid ZIP name")?;
        let source = source.replace('\\', "/");
        let expected = format!("Upload/{}", state.folder);
        let executable = program.replace('\\', "/").to_ascii_lowercase();
        // The command describes the operation. Neither operand is opened,
        // and no executable, including the named 7za.exe, is run.
        if action != "a" || stamp.is_empty() || stamp.len() > 24
            || !stamp.bytes().all(|b| b.is_ascii_digit())
            || !(executable == "swapget/7za.exe" || executable.ends_with("/swapget/7za.exe"))
            || !(source == expected || source.ends_with(&format!("/{expected}"))) {
            return Err("Invalid local ZIP operation".into());
        }
        state.finish(leaf)?;
        Ok(Value::integer(0))
    }

}

// Only file transport and schema validation live here. The stored KS owns
// directory traversal, lookup by name, volume selection and per-row output.
// No untrusted ZIP name is extracted to disk.
pub(super) struct Import {
    upload: PathBuf,
    folder: PathBuf,
    entries: std::collections::BTreeMap<String, Member>,
    archive: std::cell::RefCell<ZipArchive<File>>,
    expected: std::collections::HashMap<u32, (u16, u32)>,
    written: HashSet<u32>,
}
struct Member {
    index: usize,
    size: u64,
    digest: [u8;32],
}

fn script_path(path:&Path) -> PathBuf {
    PathBuf::from(super::super::path::script_path(&path.to_string_lossy()))
}
fn path_arg(name:&str)->PathBuf {
    PathBuf::from(super::super::path::script_path(name))
}

impl Import {
    pub(super) fn ensure_write(&self,scope:u32,id:u32,area:u16,volume:u32)->Result<(), Fault> {
        if scope!=0 || self.expected.get(&id)!=Some(&(area,volume)) || self.written.contains(&id) {
            return Err(format!("ZIP: непредусмотренная запись объекта {id}").into());
        }
        Ok(())
    }
    pub(super) fn ensure_replacement(&self,scope:u32,id:u32)->Result<(),Fault>{
        if scope!=0 || !self.expected.contains_key(&id) || self.written.contains(&id) {
            return Err(format!("ZIP: объект {id} не входит в список замены").into());
        }
        Ok(())
    }
    pub(super) fn saved(&mut self,id:u32){self.written.insert(id);}
    pub(super) fn directory(&self, path:&Path)->Option<&Path>{
        if self.folder==path { Some(&self.upload) } else { None }
    }
    pub(super) fn list(&self, mask:&str, mode:u32)->Result<Vec<super::super::file_list::Entry>,Fault>{
        let pattern=super::super::file_list::pattern(mask,mode)
            .map_err(|_|Fault::api(7002,"Invalid file mask"))?;
        if mode==2 {return Ok(Vec::new());}
        Ok(self.entries.iter().filter(|(name,_)| pattern.is_match(name))
            .map(|(name,m)|super::super::file_list::Entry{name:name.clone(),size:m.size,modified:0.0}).collect())
    }
    fn open(&self, path:&Path)->Result<Value,Fault>{
        use sha2::{Digest,Sha256};
        if path==self.folder {
            return Ok(Value::File(super::file_access::ReadFile::new(path.to_owned())));
        }
        let missing=||Fault::Script(Value::ScriptException("Файл отсутствует в архиве".into()));
        if path.parent()!=Some(&self.folder){return Err(missing());}
        let entry=path.file_name().and_then(|v|v.to_str()).and_then(|n|self.entries.get(n)).ok_or_else(missing)?;
        let bytes = {
            let mut archive = self.archive.borrow_mut();
            let mut member = archive.by_index(entry.index).map_err(|e| format!("ZIP: {e}"))?;
            read_entry(&mut member)?
        };
        if <[u8;32]>::from(Sha256::digest(&bytes))!=entry.digest {
            return Err("ZIP изменён во время загрузки".into());
        }
        let stream=super::InputStream::value(&bytes);
        if let Value::ReadStream(s)=&stream {s.borrow_mut().native_memory=true;}
        Ok(stream)
    }
}

impl Runtime<'_>{
    pub(crate) fn verify_package(&self)->Result<(),String>{
        if let Some(zip)=&self.package_import {
            // Some versions catch per-file exceptions and still return 200.
            // Do not commit a deletion unless every replacement was written.
            if zip.written.len()!=zip.expected.len() {
                return Err(format!("Обработано {} из {} файлов. Изменения в базе отменены.",zip.written.len(),zip.expected.len()));
            }
        }
        Ok(())
    }

    pub(super) fn package_file(&self,root:&Path,name:&str)->Result<Option<Value>,Fault>{
        if !self.maintenance_allowed || !crate::db::writer::cascade::active(){return Ok(None);}
        let raw=script_path(root).join(path_arg(name));
        let top=script_path(root).join("Upload");
        if !raw.starts_with(&top) { return Ok(None); }
        if raw==top {
            return Ok(Some(Value::File(super::file_access::ReadFile::new(upload_root(root)?))));
        }
        // Before unpacking, an existing directory of the same name must
        // stay invisible to the stored script's recursive cleanup.
        if let Some(zip)=self.package_import.as_ref().filter(|z|raw.starts_with(&z.folder)) {
            return zip.open(&raw).map(Some);
        }
        Err(Fault::Script(Value::ScriptException("Каталог пакета не открыт".into())))
    }

    pub(super) fn open_package(&mut self, words:&[String], args:&[Value])->Result<Value,Fault> {
        use sha2::{Digest,Sha256};
        if !self.maintenance_allowed || !self.document_write_allowed
            || !crate::db::writer::cascade::active() || self.package_import.is_some() {
            return Err("Загрузка ZIP доступна только в транзакции авторизованной формы".into());
        }
        let [program, action, source] = words else {return Err("Invalid ZIP operation".into());};
        let [_,cwd]=args else{return Err(Fault::api(7002,"Expected working directory"));};
        let root=PathBuf::from(self.data_root.as_deref().ok_or("Missing data root")?);
        let upload=upload_root(&root)?;
        let top=script_path(&upload);
        let tool=program.replace('\\',"/").to_ascii_lowercase();
        if action!="x" || !(tool=="swapget/7za.exe"||tool.ends_with("/swapget/7za.exe"))
            || script_path(&root).join(path_arg(&cwd.text()))!=top {
            return Err("Invalid local ZIP operation".into());
        }
        let mut name=super::super::path::script_path(source);
        let stem=name.rsplit('/').next().and_then(|leaf|leaf.split('.').next()).ok_or("Missing ZIP name")?;
        if stem.is_empty() || stem.len()>255 || stem.contains(['<','>','&','"',':','\0','\r','\n']) {
            return Err("Invalid ZIP folder".into());
        }
        let folder=top.join(stem);
        // The form may post just a temporary upload identifier. The KS
        // library selects the staging root; it cannot grant filesystem access.
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
            let callback="regdelo_getCurrentTempPath";
            let temp=self.call_host(self.get(callback)?,vec![],None,callback.into())?.text();
            let staged = format!("{}/{}", temp.trim_end_matches(['/', '\\']), name);
            let directory = self
                .attachment_destination(&staged)?
                .ok_or("Неизвестный каталог временной загрузки")?;
            let directory = directory.canonicalize().map_err(|e| e.to_string())?;
            let mut candidates = Vec::new();
            for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.file_type().map_err(|e| e.to_string())?.is_file()
                    && entry
                        .path()
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                {
                    let file = entry.path().canonicalize().map_err(|e| e.to_string())?;
                    if file.parent() != Some(directory.as_path()) {
                        return Err("ZIP вне временной загрузки".into());
                    }
                    candidates.push(file);
                }
            }
            if candidates.len() != 1 {
                return Err("Выберите один загруженный ZIP с файлами .kod".into());
            }
            name = candidates.remove(0).to_string_lossy().into_owned();
        }
        let input = root
            .join(&name)
            .canonicalize()
            .map_err(|e| format!("ZIP: {e}"))?;
        let attachment = self
            .attachment_destination(&name)?
            .map(|p| p.canonicalize())
            .transpose()
            .map_err(|e| e.to_string())?;
        if !input.starts_with(&upload) && attachment.as_ref() != Some(&input) {
            return Err("ZIP должен быть предварительно загружен через форму".into());
        }
        let mut archive = ZipArchive::new(File::open(&input).map_err(|e| e.to_string())?)
            .map_err(|e| format!("ZIP: {e}"))?;
        let host = self.dbhost.as_ref().ok_or("Database missing")?;
        let catalog = host.borrow().shared_schema(0)?;
        let volumes = host.borrow().volumes(0)?;
        let mut writable = Vec::new();
        for volume in volumes {
            if host.borrow().volume_writable(0, volume.id)? {
                let schema = host.borrow().volume_schema(0, volume.id)?;
                writable.push((volume, schema));
            }
        }
        let mut entries = std::collections::BTreeMap::new();
        let mut expected = std::collections::HashMap::new();
        let mut targets = std::collections::HashMap::new();
        let mut total = 0u64;
        // Validate the entire package and destination schemas before the first
        // DB4 transaction. Decode again on import to keep memory to one record.
        for index in 0..archive.len() {
            // Use one member handle for its size, payload and display name.
            // The KS stream still reopens it and rechecks its digest.
            crate::execution::check()?;
            let mut entry = archive.by_index(index).map_err(|e| format!("ZIP: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            total = total.checked_add(entry.size()).ok_or("ZIP size overflow")?;
            if total > MAX_PACKAGE {
                return Err("Распакованный пакет превышает 2 ГиБ".into());
            }
            let bytes = read_entry(&mut entry)?;
            let record = writer::kod::decode_file(&bytes)?;
            if matches!(record.area, 5 | 8 | 900 | 901 | 1002 | 1003 | 1010) {
                return Err(format!(
                    "Область {} не относится к данным судебного дела",
                    record.area
                )
                .into());
            }
            let oid = record.integer(1024).ok_or("KOD oid")?;
            if expected.contains_key(&oid) {
                return Err(format!("В пакете повторяется OID {oid}").into());
            }
            let (volume, schema) = writable
                .iter()
                .find(|(_, s)| s.areas.contains_key(&record.area))
                .ok_or_else(|| format!("Нет записываемого тома для области {}", record.area))?;
            writer::kod::check_schema(&record, schema, Some(&catalog))?;
            let target = match targets.entry(volume.id) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let path = host.borrow().kod_target_path(0, volume.id)?;
                    e.insert(writer::kod::CaseTarget::load(&path)?)
                }
            };
            target.check(&record, schema)?;
            expected.insert(oid,(record.area, volume.id));
            // The script sees a private, flat collection. Never expose member
            // names that could be interpreted as markup or as a relative path.
            let raw=entry.name().map_err(|e|format!("ZIP: {e}"))?;
            let leaf=raw.rsplit(['\\','/']).next().unwrap_or_default();
            let mut display=leaf.to_owned();
            if leaf.len()>200 || !leaf.chars().all(|c| c.is_alphanumeric()||" ._-()".contains(c))
                || entries.contains_key(leaf) {
                display=format!("Record_{oid}_{index}.kod");
            }
            let member=Member{index,size:entry.size(),digest:Sha256::digest(&bytes).into()};
            if entries.insert(display,member).is_some() {return Err("Повтор имени файла в ZIP".into());}
        }
        if expected.is_empty(){return Err("В ZIP нет файлов .kod".into());}
        self.package_import=Some(Import{upload,folder,entries,archive:std::cell::RefCell::new(archive),expected,written:HashSet::new()});
        Ok(Value::integer(0))
    }
}
