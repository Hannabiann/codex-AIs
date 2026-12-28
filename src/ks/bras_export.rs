//! Host operations used by the stored BRAS exporter, without Windows batch files.
use super::*;
use std::{
    io::Write,
    path::{Component, Path, PathBuf},
};
const KEY: &str = "SOFTWARE\\Kodeks\\Web\\Настройки\\Обмен с БРАС";

impl Runtime<'_> {
    /// File handoff to the external BRAS connector, limited to directories
    /// explicitly configured for this job. Database files are never targets.
    pub(super) fn bras_file_path(&self, name: &str, file_write: bool) -> Result<Option<PathBuf>, Fault> {
        if !self.bras_export_allowed { return Ok(None); }
        let data = Path::new(self.data_root.as_deref().ok_or("Data root unavailable")?);
        let requested = data.join(super::super::path::script_path(name));
        if requested.components().any(|p| matches!(p, Component::ParentDir)) {
            return Err("BRAS path contains parent traversal".into());
        }
        let reg = self.registry.as_ref().ok_or("Registry unavailable")?;
        let Some(key) = reg.open(KEY)? else { return Ok(None); };
        for setting in ["Каталог для сохранения xml", "Каталог для загрузки xml",
            "Каталог для сохранения некорректных xml", "Каталог для хранения копии результатов выгрузки для сторонних ресурсов"] {
            let Some(value) = reg.query(key, setting)?.filter(|v| !v.value.is_empty()) else { continue; };
            let configured = data.join(super::super::path::script_path(&value.value));
            if configured.components().any(|p| matches!(p, Component::ParentDir)) { continue; }
            // createPath probes a directory before creating it. Only the exact
            // configured directory may be created, not arbitrary ancestors.
            if !file_write && requested == configured { return Ok(Some(configured)); }
            let Ok(directory) = configured.canonicalize() else { continue; };
            let Some(parent) = requested.parent() else { continue; };
            if parent.canonicalize().ok().as_deref() != Some(directory.as_path()) { continue; }
            let Some(leaf) = requested.file_name() else { continue; };
            let leaf_text = leaf.to_string_lossy().to_ascii_lowercase();
            if !leaf_text.ends_with(".xml") && !leaf_text.ends_with(".xml.gz") {
                return Err("BRAS handoff requires .xml or .xml.gz files".into());
            }
            let path = directory.join(leaf);
            if let Ok(meta) = std::fs::symlink_metadata(&path) {
                if !meta.is_file() || meta.file_type().is_symlink()
                    || path.canonicalize().map_err(|e| e.to_string())?.parent() != Some(directory.as_path()) {
                    return Err("BRAS handoff target is not a regular file in its directory".into());
                }
            }
            return Ok(Some(path));
        }
        Ok(None)
    }
    /// Only the request that created an input may consume it. Interpret the
    /// batch as data, without a shell, process creation or command expansion.
    pub(super) fn execute_file_batch(&mut self, values: &[Value]) -> Result<Value, Fault> {
        // Shell.Execute uses the native five-argument order
        // command, directory, stdin, stdout, stderr.  The BRAS KS calls it
        // as `(..., null, null, new VirtualText(), null)`.  Older stored
        // scripts in the field use the reverse stream placement, so retain
        // that form as well.  The streams are intentionally not used here
        // because the file command is interpreted in-process.
        let [Value::String(command), Value::Null, Value::Null, stdout, stderr] = values else {
            return Err("File compression requires a local Shell.Execute call".into());
        };
        let native_stream = |value: &Value| matches!(value, Value::ReadStream(_) | Value::TextStream(_) | Value::RichStream(_));
        let native_shape = native_stream(stdout) && matches!(stderr, Value::Null);
        let legacy_shape = matches!(stdout, Value::Null) && native_stream(stderr);
        if !native_shape && !legacy_shape {
            return Err("File compression requires stdout and stderr streams".into());
        }
        let command = command.to_string();
        let mut words = command.trim().split('"');
        let first = words.next().unwrap_or_default().trim_end();
        let mut args = Vec::new();
        while let Some(arg) = words.next() {
            if arg.is_empty() || arg.contains(['\r','\n','\0']) ||
                !words.next().is_some_and(|s| s.trim().is_empty()) {
                return Err("Expected quoted file arguments".into());
            }
            args.push(arg);
        }
        let [xml, gzip, destinations @ ..] = args.as_slice() else {
            return Err("Missing compression arguments".into());
        };
        if gzip.strip_suffix(".gz") != Some(*xml) || destinations.is_empty() {
            return Err("Compression requires a matching output and destination".into());
        }
        let root = Path::new(self.data_root.as_deref().ok_or("Data root unavailable")?)
            .canonicalize().map_err(|e|e.to_string())?;
        let resolve = |s:&str| super::super::path::file_name(&root,s);
        let batch = resolve(first);
        let input = resolve(xml);
        let Some(Staged::Batch) = staged(&root, &batch) else {
            return Err("Unsupported command file".into());
        };
        let Some(Staged::Xml(stem)) = staged(&root, &input) else {
            return Err("Compression requires staged XML".into());
        };
        let stage = self.export_stage.get_mut();
        let plan = stage.files.get(&batch).ok_or("Command file unavailable")?;
        let copies = copy_targets(&plan.borrow().data, &args)?;
        // The stock mp_xml writer creates the temporary XML as a real file.
        // Other versions expose it as a virtual stream.  Accept both shapes,
        // while keeping the fallback restricted to the data-root temp_xml
        // directory.
        let physical_temp = temp_xml_file(&root, &input);
        let stream_bytes = if let Some(stream) = stage.files.get(&input).cloned() {
            stream.borrow().data.clone()
        } else if let Some(path) = physical_temp.as_ref() {
            std::fs::read(path).map_err(|e| format!("XML input unavailable: {e}"))?
        } else {
            return Err("XML input unavailable".into());
        };
        // Resolve every target against the registry before publishing any file.
        let reg = self.registry.as_ref().ok_or("Registry unavailable")?;
        let key = reg.open(KEY)?.ok_or("BRAS settings missing")?;
        let mut allowed = Vec::new();
        for setting in [
            "Каталог для сохранения xml",
            "Каталог для хранения копии результатов выгрузки для сторонних ресурсов",
        ] {
            if let Some(v) = reg.query(key, setting)?.filter(|v| !v.value.is_empty()) {
                let configured = super::super::path::script_path(&v.value);
                if !Path::new(&configured).components().any(|c| matches!(c,Component::ParentDir)) {
                    allowed.push(PathBuf::from(resolve(&v.value)));
                }
            }
        }
        let mut dirs = Vec::new();
        for target in copies {
            let path = PathBuf::from(resolve(target));
            if !allowed.contains(&path) {
                return Err("Compression destination is not configured for export".into());
            }
            let dir = path.canonicalize().map_err(|e| format!("Export destination: {e}"))?;
            if !dir.is_dir() {return Err("Export destination must be a directory".into());}
            if !dirs.contains(&dir) { dirs.push(dir); }
        }
        let mut compressed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        for chunk in stream_bytes.chunks(64 * 1024) {
            crate::execution::check()?;
            compressed.write_all(chunk).map_err(|e| e.to_string())?;
        }
        let bytes = compressed.finish().map_err(|e| e.to_string())?;
        for dir in dirs {
            crate::execution::check()?;
            publish(&dir, &stem, &bytes)?;
        }
        stage.files.remove(&input);
        if let Some(path) = physical_temp {
            let _ = std::fs::remove_file(path);
        }
        Ok(Value::Bool(true))
    }
}

// A batch can only compress the first argument, copy the resulting second
// argument to one or more configured destinations, then discard that result.
fn copy_targets<'a>(program:&[u8], args:&[&'a str]) -> Result<Vec<&'a str>,Fault> {
    let source = std::str::from_utf8(program).map_err(|_|"Invalid command encoding")?;
    let lines = source.lines().map(str::trim).filter(|s|!s.is_empty())
        .map(str::to_ascii_lowercase).collect::<Vec<_>>();
    let [start, copies @ .., end] = lines.as_slice() else {return Err("Incomplete compression script".into())};
    if !matches!(start.as_str(),r#"gzip.exe -9 "%~1""# | r#"gzip -9 "%~1""#)
        || end != r#"del /q "%~2""# || copies.is_empty() {
        return Err("Unsupported compression script".into());
    }
    copies.iter().map(|line| {
        line.strip_prefix(r#"copy "%~2" "%~"#).and_then(|s| s.strip_suffix('"'))
            .and_then(|s| s.parse::<usize>().ok()).filter(|n|(3..=9).contains(n))
            .and_then(|n|args.get(n-1)).copied().ok_or_else(||"Unsupported copy command".into())
    }).collect()
}

enum Staged { Directory, Batch, Xml(String) }

fn staged(root: &Path, name: &str) -> Option<Staged> {
    let root = PathBuf::from(super::super::path::script_path(&root.to_string_lossy()));
    let path = PathBuf::from(super::super::path::script_path(name));
    let relative = match path.strip_prefix(&root) {
        Ok(relative) => relative,
        Err(_error) => {
            return None;
        }
    };
    let name = relative.to_str()?.replace('\\',"/");
    let valid = |s:&str| !s.is_empty() && s.len() <= 180 &&
        s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if name.trim_end_matches('/') == "temp_xml" {return Some(Staged::Directory);}
    if name.strip_suffix(".bat").is_some_and(valid) {return Some(Staged::Batch);}
    let stem = name.strip_prefix("temp_xml/")?.strip_suffix(".xml")?;
    valid(stem).then(||Staged::Xml(stem.to_owned()))
}

/// The stock exporter writes the XML document to `<data_root>\temp_xml`.
/// This is an internal scratch area, not a user attachment directory.  Keep
/// the exact one-file shape so a script cannot turn the exception into an
/// arbitrary write outside the data root.
pub(super) fn temp_xml_file(root: &Path, name: &str) -> Option<PathBuf> {
    let root = PathBuf::from(super::super::path::script_path(&root.to_string_lossy()));
    let path = PathBuf::from(super::super::path::script_path(name));
    let relative = path.strip_prefix(&root).ok()?;
    let mut components = relative.components();
    if components.next()?.as_os_str().to_string_lossy().eq_ignore_ascii_case("temp_xml")
        && components.next().is_some() && components.next().is_none()
    {
        let leaf = relative.file_name()?.to_string_lossy();
        let lower = leaf.to_ascii_lowercase();
        if (lower.ends_with(".xml") || lower.ends_with(".xml.gz"))
            && leaf.len() <= 180 && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Some(root.join("temp_xml").join(leaf.as_ref()));
        }
    }
    None
}

/// An export job owns its scratch files. Directory probes, writes and
/// deletion never modify the installed scripts or scratch files on disk.
#[derive(Default)]
pub(super) struct Workspace { files: HashMap<String,Rc<InputStream>> }

impl Workspace {
    pub(super) fn clear(&mut self) { self.files.clear(); }
    pub(super) fn operation(&mut self,root:&Path,name:&str,op:&str)->Option<bool>{
        Some(match (staged(root,name)?,op) {
            (Staged::Directory,"MkDir") => true,
            (Staged::Directory,_) => false,
            (_,"Unlink") => self.files.remove(name).is_some(),
            _ => false,
        })
    }
    pub(super) fn open(&mut self,root:&Path,name:&str,create:bool)->Result<Option<Value>,Fault>{
        let Some(kind) = staged(root,name) else {return Ok(None)};
        if matches!(kind,Staged::Directory) {
            return Ok(Some(Value::DirectoryProbe(file_access::ReadFile::directory(root.join("temp_xml")))));
        }
        if !create {
            if let Some(s) = self.files.get(name) { return Ok(Some(Value::ReadStream(s.clone()))); }
            return Err(Fault::api(672,format!("Can't open file {name} (DOS error 2 - File not found)")));
        }
        let Value::ReadStream(stream) = InputStream::value(&[]) else {unreachable!()};
        stream.borrow_mut().virtual_text = true;
        stream.properties.borrow_mut().insert("\0file_name".into(),Value::String(name.into()));
        self.files.insert(name.into(),stream.clone());
        Ok(Some(Value::ReadStream(stream)))
    }
}

fn publish(dir: &Path, stem: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    // A consumer sees only complete .gz files. A crash leaves a .part file,
    // never a truncated delivery; existing deliveries are not overwritten.
    for number in 0..1000 {
        let name = if number == 0 {
            format!("{stem}.xml.gz")
        } else {
            format!("{stem}-{number}.xml.gz")
        };
        let final_path = dir.join(&name);
        if final_path.exists() {
            continue;
        }
        let temporary = dir.join(format!(".{name}.{}.part", std::process::id()));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        };
        let result = (|| {
            file.write_all(bytes).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            drop(file);
            publish_complete(&temporary, &final_path)
                .map_err(|e| format!("BRAS publish {}: {e}", final_path.display()))?;
            #[cfg(unix)]
            std::fs::File::open(dir)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())?;
            Ok(final_path)
        })();
        let _ = std::fs::remove_file(&temporary);
        return result;
    }
    Err("BRAS export filename collision".into())
}

// Windows delivery directories can be SMB shares: do not require hard-link
// support there. Neither implementation replaces an existing delivery.
#[cfg(windows)]
pub(super) fn publish_complete(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let from: Vec<_> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<_> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // MOVEFILE_WRITE_THROUGH, without MOVEFILE_REPLACE_EXISTING.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 8) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[cfg(not(windows))]
pub(super) fn publish_complete(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::hard_link(from, to)
}
