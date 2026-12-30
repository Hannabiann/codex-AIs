//! KS file access with scoped log, deletion archive and attachment writes.
use super::*;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub(super) struct WriteFile {
    pub name: String,
    pub charset: crate::ks::shared_cell::Cell<String>,
    pub file: crate::ks::shared_cell::Cell<Option<std::fs::File>>,
    log_path: Option<PathBuf>,
    // Atomic output is a single-use destination for File.copyTo. Opening
    // the file alone must never truncate or publish a recipient's packet.
    pub(super) publication: Option<crate::ks::shared_cell::Cell<Option<PathBuf>>>,
    generation: std::sync::atomic::AtomicU64,
}


impl WriteFile {
    pub(super) fn skip_count(values: &[Value]) -> Result<u64, Fault> {
        // File.skip takes an unsigned 32-bit count. Native negative integers
        // wrap and therefore reach EOF; non-integer arguments are type errors.
        Ok(stream_read::integer(values)? as u32 as u64)
    }
    // crc(count) consumes up to count bytes, just like skip(count). Read
    // incrementally so that checking an attachment never buffers a whole file.
    pub(super) fn crc(file: &mut std::fs::File, args: &[Value]) -> Result<Value, Fault> {
        use std::io::Read;
        let mut input = file.take(Self::skip_count(args)?);
        let mut buf = [0u8; 16384];
        let mut crc = 0;
        loop {
            crate::execution::check()?;
            let n = input.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 { break; }
            crc = crate::db::writer::update_crc16(crc, &buf[..n]);
        }
        Ok(Value::integer(i64::from(crc)))
    }
    pub(super) fn last_modified(meta: &std::fs::Metadata) -> Result<Value, Fault> {
        if !meta.is_file() { return Ok(Value::Null); }
        let time = meta.modified().map_err(|e| e.to_string())?;
        let millis = super::super::file_list::modified_millis(time);
        Ok(Value::Date(super::super::date::Date::from_number(millis)?.handle()))
    }
    pub(super) fn read(file: &mut std::fs::File, method: &str, args: &[Value], utf8: bool) -> Result<Value, Fault> {
        use std::io::{Read, Seek, SeekFrom};
        if method == "crc" { return Self::crc(file, args); }
        let charset = if utf8 || method == "readLineUtf8" { "utf-8" } else { "windows-1251" };
        if matches!(method, "readLine" | "readLineUtf8") {
            let limit = if method == "readLineUtf8" { 0 } else { stream_read::line_limit(args)? };
            let mut input = std::io::BufReader::new(&mut *file);
            let result = stream_read::line_bytes(&mut input, limit, 16 * 1024 * 1024);
            let position = input.stream_position().map_err(|e| e.to_string())?;
            drop(input);
            // Discard the buffered look-ahead without advancing the file past
            // the byte consumed by the KS line-reading contract.
            file.seek(SeekFrom::Start(position)).map_err(|e| e.to_string())?;
            return match result? {
                Some(bytes) => stream_read::text(&bytes, charset),
                None => Ok(Value::Null),
            };
        }
        let count = if method == "readByte" { 1 } else { stream_read::byte_count(args)? };
        if count > 16 * 1024 * 1024 { return Err("file read size limit".into()); }
        let mut bytes = Vec::new();
        Read::take(&mut *file, count as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if method == "readByte" {
            return Ok(bytes.first().map_or(Value::Null, |b| Value::integer(i64::from(*b))));
        }
        stream_read::text(&bytes, charset)
    }
    fn new(name: &str, file: std::fs::File) -> Arc<Self> {
        Self::open(name, Some(file), None, None)
    }
    fn log(name: &str, path: PathBuf, file: std::fs::File) -> Arc<Self> {
        Self::open(name, Some(file), Some(path), None)
    }
    fn publication(name: &str, path: PathBuf) -> Arc<Self> {
        Self::open(name, None, None, Some(path))
    }
    fn open(name: &str, file: Option<std::fs::File>, log_path: Option<PathBuf>, target: Option<PathBuf>) -> Arc<Self> {
        use crate::ks::shared_cell::Cell;
        let version = if log_path.is_some() { crate::runtime_logs::generation() } else { 0 };
        Arc::new(Self {
            name: name.into(), charset: Cell::new("windows-1251".into()),
            file: Cell::new(file), log_path, generation: std::sync::atomic::AtomicU64::new(version),
            publication: target.map(|p| Cell::new(Some(p))),
        })
    }
    pub fn lock_log(&self) -> Result<Option<std::sync::MutexGuard<'static, ()>>, String> {
        let Some(path) = &self.log_path else { return Ok(None) };
        let guard = crate::runtime_logs::write_guard();
        if self.generation.load(std::sync::atomic::Ordering::Relaxed) != crate::runtime_logs::generation() && self.file.borrow().is_some() {
            *self.file.borrow_mut() = Some(std::fs::OpenOptions::new().read(true).append(true).create(true).open(path).map_err(|e|e.to_string())?);
            self.generation.store(crate::runtime_logs::generation(), std::sync::atomic::Ordering::Relaxed);
        }
        Ok(Some(guard))
    }
    pub fn is_log(&self) -> bool { self.log_path.is_some() }
}

#[derive(Debug)]
pub(super) struct ReadFile {
    // Only path is used for filesystem operations. name is the KS value
    // captured at open time, and remains available even after close().
    pub path: PathBuf,
    pub name: String,
    pub properties: super::Object,
}
impl ReadFile {
    pub fn directory(path: PathBuf) -> Rc<Self> {
        let name = super::super::path::file_path_text(&super::super::path::script_path(
            &path.to_string_lossy(),
        ));
        Self::new(path, name, true)
    }

    fn new(path: PathBuf, name: String, directory: bool) -> Rc<Self> {
        let name = if directory {
            super::super::path::directory_name(name)
        } else {
            name
        };
        Rc::new(Self {
            path,
            name,
            properties: Rc::new(RefCell::new(std::collections::HashMap::from([
                ("CharSet".into(), Value::String("windows-1251".into())),
                ("\0stream".into(), Value::Null),
            ]))),
        })
    }
    pub fn charset(&self)->Result<String,Fault> {
        super::shared_graph::refresh(&self.properties)?;
        Ok(self.properties.borrow().get("CharSet").map(Value::text).unwrap_or_else(||"windows-1251".into()))
    }
    pub fn stream(&self)->Result<Option<Rc<InputStream>>,Fault> {
        super::shared_graph::refresh(&self.properties)?;
        Ok(match self.properties.borrow().get("\0stream") {Some(Value::ReadStream(s))=>Some(s.clone()),_=>None})
    }
    // File.skip/readByte/read(n) are also used to inspect headers of volumes
    // several GiB in size. Keep a 64-bit offset shared by aliases of the File.
    // A KS Integer would truncate it on a second skip past 4 GiB.
    pub(super) fn offset(&self) -> Result<Option<u64>, Fault> {
        super::shared_graph::refresh(&self.properties)?;
        match self.properties.borrow().get("\0offset") {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.borrow().parse().map_err(|_| "bad file offset")?)),
            _ => Err(Fault::api(7002, "File closed")),
        }
    }
    pub fn close(&self) -> Result<(), Fault> {
        if self.is_directory() {
            return Ok(());
        }
        if let Some(stream) = self.stream()? {
            stream.borrow_mut().closed = true;
        }
        self.set("\0offset", Value::Null)?;
        Ok(())
    }
    pub(super) fn is_directory(&self) -> bool {
        self.name.ends_with(std::path::MAIN_SEPARATOR)
    }
    pub(super) fn is_open(&self) -> Result<bool, Fault> {
        super::shared_graph::refresh(&self.properties)?;
        Ok(!matches!(self.properties.borrow().get("\0offset"), Some(Value::Null)))
    }
    pub fn read_bounded(
        &self,
        meta: &std::fs::Metadata,
        method: &str,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use std::io::{Seek, SeekFrom};
        let offset = self.offset()?;
        if !meta.is_file() || method == "copyTo" || self.stream()?.is_some() {
            return Ok(None);
        }
        // reset() sets a cursor only. Avoid buffering an entire packet
        // just before File.copyTo transfers it in chunks.
        if offset.is_none() && meta.len() < 1024 * 1024 && method != "reset" {
            return Ok(None);
        }
        let pos = offset.unwrap_or(0).min(meta.len());
        let (next, value) = match method {
            "skip" => {
                let n = WriteFile::skip_count(args)?.min(meta.len() - pos);
                (pos + n, Value::integer(n as u32 as i32 as i64))
            }
            "reset" => (0, Value::Bool(true)),
            "read" if stream_codec::is_target(args) => return Ok(None),
            "read" if stream_read::byte_count(args)? > 16 * 1024 * 1024 => return Ok(None),
            "read" | "readBytes" | "readByte" | "readLine" | "readLineUtf8" | "crc" => {
                let mut file = std::fs::File::open(&self.path)
                    .map_err(|e| script_io("open", &self.path, e))?;
                file.seek(SeekFrom::Start(pos))
                    .map_err(|e| script_io("seek", &self.path, e))?;
                let result = WriteFile::read(&mut file, method, args, self.charset()? == "utf-8")?;
                (file.stream_position().map_err(|e| e.to_string())?, result)
            }
            _ => return Ok(None),
        };
        self.set("\0offset", Value::String(next.to_string().into()))?;
        Ok(Some(value))
    }
    // Use one cursor for read, copyTo and stream filters such as ToBase64.
    pub fn input(&self, meta: &std::fs::Metadata) -> Result<Rc<InputStream>, Fault> {
        if !meta.is_file() || meta.len() > crate::http_form::MAX_UPLOAD_BODY as u64 {
            return Err("file stream size/type limit".into());
        }
        let stream = match self.stream()? {
            Some(stream) => stream,
            None => {
                use std::io::Read;
                let offset = self.offset()?.unwrap_or(0);
                let mut bytes = Vec::new();
                std::fs::File::open(&self.path)
                    .and_then(|f| {
                        f.take(crate::http_form::MAX_UPLOAD_BODY as u64 + 1)
                            .read_to_end(&mut bytes)
                    })
                    .map_err(|e| Fault::Script(Value::String(e.to_string().into())))?;
                if bytes.len() > crate::http_form::MAX_UPLOAD_BODY {
                    return Err("file stream size/type limit".into());
                }
                let input = InputStream::value(&bytes);
                let Value::ReadStream(stream) = &input else { unreachable!() };
                let stream = stream.clone();
                stream.borrow_mut().position = offset.min(bytes.len() as u64) as usize;
                self.set("\0stream", input)?;
                stream
            }
        };
        if stream.borrow().closed { return Err(Fault::api(7002, "File closed")); }
        stream.borrow_mut().charset = self.charset()?;
        Ok(stream)
    }
    pub fn set(&self,key:&str,value:Value)->Result<(),Fault> {
        let change=super::shared_graph::Mutation::begin(Some(&self.properties),Some(key))?;
        self.properties.borrow_mut().insert(key.into(),value);
        change.finish(Ok(()))
    }
}

fn script_io(operation: &str, path: &Path, error: std::io::Error) -> Fault {
    Fault::Script(Value::String(format!(
        "{operation} {}: {error}",
        path.display()
    ).into()))
}

// File-open failures are catchable by KS as Error.Code 672. Show the
// requested name, never the private storage or log redirection path.
fn open_error(name: &str, code: i32, text: &str) -> Fault {
    Fault::api(
        672,
        format!("Can't open file {name} (DOS error {code} - {text})"),
    )
}

pub(super) fn open_io(name: &str, path: &Path, e: std::io::Error) -> Fault {
    use std::io::ErrorKind;
    match e.kind() {
        _ if name.ends_with(std::path::MAIN_SEPARATOR)
            && (e.kind() == ErrorKind::NotADirectory
                || cfg!(windows) && e.raw_os_error() == Some(267)) =>
        {
            open_error(name, 267, "Неверно задано имя папки")
        }
        ErrorKind::NotFound | ErrorKind::NotADirectory => {
            if path.parent().is_some_and(Path::is_dir) {
                open_error(name, 2, "Не удается найти указанный файл")
            } else {
                open_error(name, 3, "Системе не удается найти указанный путь")
            }
        }
        ErrorKind::PermissionDenied => open_error(name, 5, "Отказано в доступе"),
        _ => open_error(name, e.raw_os_error().unwrap_or(1), &e.to_string()),
    }
}

// Match paths before touching the source filesystem: data/log and its parents
// need not exist. Parent components are resolved before deciding permissions.
pub(super) fn log_relative(root: &Path, name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let canonical_root = root;
    let root = PathBuf::from(super::super::path::script_path(&root.to_string_lossy()));
    let path = root.join(name.replace('\\', "/"));
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(part.as_os_str()),
        }
    }
    // SPD's DebugLog opens time.log at the data root. Redirect root-level
    // journals too, without ever opening the original file for writing.
    if normalized.parent() == Some(root.as_path())
        && normalized
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("log"))
    {
        return Some(PathBuf::from(format!(
            "root-{}",
            normalized.file_name()?.to_string_lossy()
        )));
    }
    let direct = (|| {
        let mut components = normalized.components();
        for expected in root.components() {
            let actual = components.next()?;
            let equal = if cfg!(windows) {
                actual.as_os_str().to_string_lossy().to_lowercase()
                    == expected.as_os_str().to_string_lossy().to_lowercase()
            } else {
                actual == expected
            };
            if !equal {
                return None;
            }
        }
        // The KS namespace spells this logical directory both "log" and
        // "Log". Redirect either spelling on Unix too, without making the
        // actual data-root prefix or journal filenames case-insensitive.
        if !matches!(components.next()?, Component::Normal(n) if n.eq_ignore_ascii_case("log") || n.eq_ignore_ascii_case(crate::runtime_logs::DIRECTORY)) {
            return None;
        }
        Some(components.collect())
    })();
    if direct.is_some() {
        return direct;
    }
    #[cfg(windows)]
    {
        // An absolute KS path can use an 8.3 spelling while data_root uses
        // the canonical long name. Resolve only the existing data prefix;
        // the logical log directory itself may not exist and is redirected.
        let components: Vec<_> = normalized.components().collect();
        let mut parent = PathBuf::new();
        for (i, component) in components.iter().enumerate() {
            if matches!(component, Component::Normal(n) if n.eq_ignore_ascii_case("log") || n.eq_ignore_ascii_case(crate::runtime_logs::DIRECTORY))
                && parent.canonicalize().ok().as_deref() == Some(canonical_root)
            {
                return Some(components[i + 1..].iter().collect());
            }
            parent.push(component.as_os_str());
        }
    }
    None
}

impl Runtime<'_> {
    // The vendor deletion form saves .kod recovery files in this one subtree.
    // Validate each existing ancestor, including junctions, before creating it.
    fn deletion_destination(&self, root: &Path, name: &str) -> Result<Option<PathBuf>, Fault> {
        if !self.document_write_allowed {
            return Ok(None);
        }
        let path = root.join(name.replace('\\', "/"));
        let components = path.components().collect::<Vec<_>>();
        if components.iter().any(|p| matches!(p, Component::ParentDir)) {
            return Err("Deletion archive path traversal".into());
        }
        // createPath passes an absolute KS spelling (C:/...), whereas Windows
        // canonicalize returns a verbatim path (\\?\C:\...). Resolve the
        // existing data prefix, also accepting its native 8.3 spelling.
        let mut parent = PathBuf::new();
        let mut suffix = None;
        for (i, part) in components.iter().enumerate() {
            if matches!(part, Component::Normal(p) if p.eq_ignore_ascii_case("DelObject"))
                && parent.canonicalize().ok().as_deref() == Some(root)
            {
                suffix = Some(&components[i + 1..]);
                break;
            }
            parent.push(part.as_os_str());
        }
        let Some(parts) = suffix else {
            return Ok(None);
        };
        let mut destination = root.join("DelObject");
        for part in std::iter::once(None).chain(parts.iter().copied().map(Some)) {
            if let Some(part) = part {
                let Component::Normal(p) = part else {
                    return Err("Deletion archive path traversal".into());
                };
                destination.push(p);
            }
            if std::fs::symlink_metadata(&destination).is_ok() {
                let resolved = destination
                    .canonicalize()
                    .map_err(|e| script_io("Deletion archive", &destination, e))?;
                if !resolved.starts_with(root.join("DelObject")) {
                    return Err("Deletion archive outside data root".into());
                }
            }
        }
        Ok(Some(destination))
    }
    fn file_root(&self) -> Result<PathBuf, Fault> {
        Path::new(self.data_root.as_ref().ok_or("File requires data root")?)
            .canonicalize()
            .map_err(|e| Fault::Host(format!("File data root: {e}")))
    }

    fn log_destination(&self, root: &Path, relative: &Path) -> Result<PathBuf, Fault> {
        let configured = self.log_root.as_ref().ok_or(
            "KODEKS_LOG_DIR is required for KS log writes; use a separate existing directory",
        )?;
        let log_root = configured
            .canonicalize()
            .map_err(|e| format!("KODEKS_LOG_DIR {}: {e}", configured.display()))?;
        if !log_root.is_dir() {
            return Err("KODEKS_LOG_DIR must be a directory".into());
        }
        crate::runtime_logs::validate_root(root, &log_root)?;
        // Server journals own these two names. A vendor KS file must never
        // truncate them through new File("Log/error.log", true).
        let reserved = relative.to_string_lossy();
        let renamed;
        let relative = if reserved.eq_ignore_ascii_case("error.log") || reserved.eq_ignore_ascii_case("access.log") {
            renamed = PathBuf::from(format!("ks-{}", reserved.to_ascii_lowercase()));
            renamed.as_path()
        } else { relative };
        let mut destination = log_root.clone();
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err("log path must stay within KODEKS_LOG_DIR".into());
            };
            destination.push(name);
            match std::fs::symlink_metadata(&destination) {
                Ok(_) => {
                    let resolved = destination
                        .canonicalize()
                        .map_err(|e| script_io("log path", &destination, e))?;
                    if !resolved.starts_with(&log_root) {
                        return Err(format!(
                            "log path outside configured directory: {}",
                            destination.display()
                        )
                        .into());
                    }
                    destination = resolved;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(script_io("log path", &destination, e)),
            }
        }
        Ok(destination)
    }

    fn schedule_destination(&self, root: &Path, name: &str) -> Result<Option<PathBuf>, Fault> {
        if self.schedule_export_allowed {
            // XMLpath comes from the configured catalog snapshot, never from
            // submitted form fields. Only the native daily schedule is writable.
            let configured = self.request_baseline.as_ref()
                .and_then(|(_,_,settings)| settings.get("XMLpath")).map(Value::text)
                .filter(|s| !s.is_empty());
            if let Some(configured) = configured {
                let directory = root.join(configured.replace('\\', "/"));
                let requested = root.join(name.replace('\\', "/"));
                let leaf = requested.file_name().and_then(|s|s.to_str()).unwrap_or("");
                if leaf.len() == 11 && leaf.starts_with("sud") && leaf.ends_with(".xml")
                    && leaf.as_bytes()[3..7].iter().all(u8::is_ascii_digit)
                    && !requested.components().any(|p|matches!(p,Component::ParentDir)) {
                    let directory = directory.canonicalize().map_err(|e|script_io("XMLpath",&directory,e))?;
                    let parent = requested.parent().ok_or("schedule file has no parent")?
                        .canonicalize().map_err(|e|script_io("Schedule",&requested,e))?;
                    if parent == directory && directory.is_dir() {
                        let destination = directory.join(leaf);
                        if let Ok(meta) = std::fs::symlink_metadata(&destination) {
                            if !meta.is_file() || meta.file_type().is_symlink()
                                || destination.canonicalize().map_err(|e|script_io("Schedule",&destination,e))?.parent() != Some(directory.as_path()) {
                                return Err("Schedule destination is not a regular file".into());
                            }
                        }
                        return Ok(Some(destination));
                    }
                }
            }
        }
        Ok(None)
    }

    // A KS logger may release and reopen the stream for every line. On
    // Windows reuse its file only if no KS reference survives the release.
    // The request, canonical path, file identity and rotation must all match.
    // Explicit close takes the handle away. Never reuse a create/truncate.
    #[cfg(windows)]
    fn take_log_file(&self, path: &Path) -> Option<std::fs::File> {
        use std::io::Seek;
        use std::os::windows::fs::OpenOptionsExt;

        let stream = Arc::try_unwrap(self.last_log.borrow_mut().take()?).ok()?;
        if stream.log_path.as_deref() != Some(path)
            || stream.generation.load(std::sync::atomic::Ordering::Relaxed)
                != crate::runtime_logs::generation()
        {
            return None;
        }
        let mut file = stream.file.borrow_mut().take()?;
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        let current = std::fs::OpenOptions::new().read(true)
            .access_mode(FILE_READ_ATTRIBUTES).open(path).ok()?;
        let attributes = current.metadata().ok()?;
        if !attributes.is_file()
            || attributes.permissions().readonly()
            || !crate::file_identity::same_file(&file, &current)
        {
            return None;
        }
        file.rewind().ok()?;
        Some(file)
    }

    // A generic readable KS File may be a database or a settings file, not
    // a mail attachment. Limit the mail object to an existing exchange grant,
    // script scratch files and the redirected log namespace. Recheck at send.
    pub(super) fn mail_path(&self, name: &str, create: bool) -> Result<(PathBuf, bool), Fault> {
        let root = self.file_root()?;
        let local = super::super::path::script_path(name);
        let denied = || Fault::api(668, "Mail file outside permitted directories");
        if local.is_empty()
            || local.starts_with("//")
            || local.ends_with('/')
            || local
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '*' | '?' | '<' | '>' | '|'))
            || Path::new(&local)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(denied());
        }
        let base = PathBuf::from(super::super::path::script_path(&root.to_string_lossy()));
        let path = base.join(&local);
        let relative = path.strip_prefix(&base).map_err(|_| denied())?;
        for part in relative.components() {
            let Component::Normal(part) = part else {
                return Err(denied());
            };
            let part = part.to_string_lossy();
            let device = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            if part.contains(':')
                || part.ends_with([' ', '.'])
                || matches!(
                    device.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                || (device.starts_with("COM") || device.starts_with("LPT"))
                    && matches!(
                        &device[3..],
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
            {
                return Err(denied());
            }
        }
        let file = relative
            .file_name()
            .ok_or_else(denied)?
            .to_string_lossy()
            .to_ascii_lowercase();
        if file.contains(".db4")
            || file.contains(".dbs")
            || file.ends_with(".settings")
            || file.ends_with(".codex-lock")
            || file.ends_with(".codex-journal")
        {
            return Err(denied());
        }
        let (target, log) = if let Some(rel) = log_relative(&root, &local) {
            if matches!(file.as_str(), "error.log" | "access.log")
                || rel.as_os_str().is_empty()
                || rel
                    .components()
                    .any(|c| c.as_os_str().eq_ignore_ascii_case("OLD_Log"))
                || create && file.ends_with(".log")
            {
                return Err(denied());
            }
            let dest = self.log_destination(&root, &rel)?;
            // log_destination resolves aliases for ordinary script logs.
            // A mail grant must never follow them to a different journal.
            let expected = self
                .log_root
                .as_ref()
                .and_then(|p| p.canonicalize().ok())
                .ok_or_else(denied)?
                .join(&rel);
            if dest != expected {
                return Err(denied());
            }
            (dest, true)
        } else if relative.starts_with(".codex-ks-temp") {
            let dest = root.join(relative);
            let parent = dest.parent().ok_or_else(denied)?;
            if !self.is_script_temp_file(&dest)
                || parent.canonicalize().ok().as_deref() != Some(parent)
            {
                return Err(denied());
            }
            (dest, false)
        } else if let Some(dest) = self.exchange_path(name, create)? {
            if !self.exchange_work_file(&dest) {
                return Err(denied());
            }
            (dest, false)
        } else {
            return Err(denied());
        };
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_file() && target.canonicalize().ok().as_ref() == Some(&target) => {
                ()
            }
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(denied()),
        }
        Ok((target, log))
    }

    pub(super) fn open_file(&self, name: &str, create: bool) -> Result<Value, Fault> {
        let root = self.file_root()?;
        let public = super::super::path::file_name(&root, name);
        let invalid_directory = || open_error(&public, 267, "Неверно задано имя папки");
        let directory_only = public.ends_with(std::path::MAIN_SEPARATOR);
        // A trailing slash must never be stripped by a grant resolver and
        // turn a directory probe into a create/truncate of a regular file.
        let create = create && !directory_only;
        if self.bras_export_allowed {
            if let Some(path) = super::bras_export::temp_xml_file(&root, &public) {
                if create {
                    std::fs::create_dir_all(path.parent().ok_or("temp_xml has no parent")?)
                        .map_err(|e| open_io(&public, &path, e))?;
                    let file = std::fs::OpenOptions::new()
                        .read(true).write(true).create(true).truncate(true).open(&path)
                        .map_err(|e| open_io(&public, &path, e))?;
                    return Ok(Value::LogFile(WriteFile::new(&public, file)));
                }
                if path.is_file() {
                    return Ok(Value::File(ReadFile::new(path, public.clone(), false)));
                }
            }
            if let Some(file) = self.export_stage.borrow_mut().open(&root, &public, create)? {
                if directory_only && !matches!(file, Value::DirectoryProbe(_)) {
                    return Err(invalid_directory());
                }
                return Ok(file);
            }
        }
        let read_file = |path: PathBuf| -> Result<Value, Fault> {
            let meta = std::fs::metadata(&path).map_err(|e| open_io(&public, &path, e))?;
            if directory_only && !meta.is_dir() {
                return Err(invalid_directory());
            }
            Ok(Value::File(ReadFile::new(
                path,
                public.clone(),
                meta.is_dir(),
            )))
        };
        if self.maintenance_allowed {
            let entry = if create {
                self.package_entry(&root, name)?
            } else {
                self.package_file(&root, name)?
            };
            if let Some(stream) = entry {
                return Ok(stream);
            }
        }
        if let Some((path, writable)) = request_file::resolve(&root, name, create)? {
            if writable && !directory_only {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .truncate(create)
                    .open(&path)
                    .map_err(|e| open_io(&public, &path, e))?;
                return Ok(Value::LogFile(WriteFile::new(&public, file)));
            }
            return read_file(path);
        }
        if let Some(path) = self.bras_file_path(name, create)? {
            if create {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&path)
                    .map_err(|e| open_io(&public, &path, e))?;
                return Ok(Value::LogFile(WriteFile::new(&public, file)));
            }
            return read_file(path);
        }
        if !create {
            if let Some(path)=self.exchange_probe(&root,name)? {
                return Ok(Value::DirectoryProbe(ReadFile::new(path, public, true)));
            }
        }
        if let Some((path,slot,local))=self.codec_path(&root,name) {
            if directory_only {return Err(invalid_directory());}
            if create && local && !self.codec_present(slot,true){
                return Ok(Value::LogFile(WriteFile::publication(&public,path)));
            }
            if create||!self.codec_present(slot,local) {
                return Err(open_error(&public,2,"Файл не найден"));
            }
            let token=ReadFile::new(path,public,false);
            token.set("\0codec",Value::Bool(true))?;
            return Ok(Value::File(token));
        }
        if self.ftp_command_file(name)? {
            return self.ftp_command_stream(create);
        }
        if let Some(path) = self.exchange_path(name, create)? {
            if create && self.exchange_publication(&path)? {
                if path.exists() {
                    return Err(Fault::Script(Value::ScriptException(
                        "Файл доставки уже существует".into(),
                    )));
                }
                return Ok(Value::LogFile(WriteFile::publication(&public, path)));
            }
            if create {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&path)
                    .map_err(|e| open_io(&public, &path, e))?;
                return Ok(Value::LogFile(WriteFile::new(&public, file)));
            }
            return read_file(path);
        }
        if create {
            if let Some(destination) = self.schedule_destination(&root, name)? {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&destination)
                    .map_err(|e| open_io(&public, &destination, e))?;
                return Ok(Value::LogFile(WriteFile::new(&public, file)));
            }
        }
        if let Some(path) = self.attachment_destination(name)? {
            if create {
                if self.letter_attachment.is_some() && !self.is_script_temp_file(&path) {
                    let staged = self.stage_receipt(&path)?;
                    let file = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create_new(true)
                        .open(&staged)
                        .map_err(|e| open_io(&public, &path, e))?;
                    return Ok(Value::LogFile(WriteFile::new(&public, file)));
                }
                if !self.attachment_write_allowed && !self.is_script_temp_file(&path) {
                    return Err("attachment writes require authenticated registration".into());
                }
                let temporary = self.is_script_temp_file(&path);
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(temporary)
                    .create(!temporary)
                    .truncate(!temporary)
                    .open(&path)
                    .map_err(|e| open_io(&public, &path, e))?;
                if temporary {
                    self.temp_commands.borrow_mut().track(&public, &path);
                }
                return Ok(Value::LogFile(WriteFile::new(&public, file)));
            }
            return read_file(path);
        }
        if create {
            if let Some(path) = self.deletion_destination(&root, name)? {
                if !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("kod"))
                {
                    return Err("Deletion archive requires .kod".into());
                }
                let path = crate::db::writer::cascade::archive(&path)?.unwrap_or(path);
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&path)
                    .map_err(|e| open_io(&public, &path, e))?;
                return Ok(Value::LogFile(WriteFile::new(&public, file)));
            }
        }
        if let Some(relative) = log_relative(&root, name) {
            if self.log_root.is_some() || create {
                let _guard = crate::runtime_logs::write_guard();
                let destination = self.log_destination(&root, &relative)?;
                // Probes and listings refer to the same directory as log writes.
                // No source log directory is required, and none is created.
                let open = || {
                    std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(create)
                        .truncate(create)
                        .open(&destination)
                        .map_err(|e| open_io(&public, &destination, e))
                };
                let file = if create {
                    if destination.is_dir() {
                        return Ok(Value::File(ReadFile::new(destination, public, true)));
                    }
                    open()?
                } else {
                    let meta = std::fs::metadata(&destination)
                        .map_err(|e| open_io(&public, &destination, e))?;
                    if meta.is_dir() {
                        return Ok(Value::File(ReadFile::new(destination, public, true)));
                    }
                    if directory_only {
                        return Err(invalid_directory());
                    }
                    #[cfg(windows)]
                    let cached = if meta.is_file() && !meta.permissions().readonly() {
                        self.take_log_file(&destination)
                    } else {
                        None
                    };
                    #[cfg(not(windows))]
                    let cached = None;
                    match cached {
                        Some(handle) => handle,
                        None => open()?,
                    }
                };
                let stream = WriteFile::log(&public, destination, file);
                #[cfg(windows)]
                self.last_log.replace(Some(stream.clone()));
                return Ok(Value::LogFile(stream));
            }
        }
        let path = root.join(name.replace('\\', "/"));
        if create && !path.is_dir() {
            return Err(format!(
                "File creation outside configured log directory is not implemented: {name}"
            )
            .into());
        }
        let path = crate::db::writer::cascade::archive_read(&path).unwrap_or(path);
        let path = path
            .canonicalize()
            .map_err(|e| open_io(&public, &path, e))?;
        if !path.starts_with(&root) {
            // Settings forms probe existing exchange directories before a
            // transfer has acquired its file-access scope. A metadata-only
            // handle allows existence/isDirectory checks, but cannot list,
            // read or write anything in that directory.
            if path.is_dir() {
                return Ok(Value::DirectoryProbe(ReadFile::new(path, public, true)));
            }
            return Err(Fault::Script(Value::String(
                format!(
                    "File outside data root: resolved={}, root={}",
                    path.display(),
                    root.display()
                )
                .into(),
            )));
        }
        read_file(path)
    }

    pub(super) fn log_path_operation(
        &mut self,
        operation: &str,
        values: &[Value],
    ) -> Result<Value, Fault> {
        let [value] = values else {
            return Err(format!("{operation} expects one path").into());
        };
        if !matches!(value, Value::String(_) | Value::FilePath(_)) {
            return Err(format!("{operation} requires a string or FilePath").into());
        }
        let name = value.text();
        let root = self.file_root()?;
        if self.bras_export_allowed {
            let public = super::super::path::file_name(&root, &name);
            if let Some(result) = self.export_stage.get_mut().operation(&root, &public, operation) {
                return Ok(Value::Bool(result));
            }
        }
        if let Some(path) = self.bras_file_path(&name, operation == "Unlink")? {
            return match operation {
                "MkDir" => Ok(Value::Bool(std::fs::create_dir(&path).is_ok())),
                "Unlink" => Ok(Value::Bool(std::fs::remove_file(&path).is_ok())),
                _ => Err("BRAS handoff does not remove directories".into()),
            };
        }
        if operation=="MkDir" {
            if let Some(result)=self.exchange_mkdir(&root,&name)?{return Ok(Value::Bool(result));}
        }
        if operation=="Unlink" && self.ftp_command_file(&name)?{
            return Ok(Value::Bool(self.discard_ftp_commands()));
        }
        if let Some(result) = self.exchange_release(operation, &name)? {
            return Ok(Value::Bool(result));
        }
        if let Some(path) = self.exchange_path(&name, operation == "Unlink")? {
            // CREATE_ALWAYS calls Unlink first. Never discard a concurrent
            // delivery, even if the sender has selected the same name.
            if let Some(result) = self.protected_exchange_operation(operation, &path)? {
                return Ok(Value::Bool(result));
            }
            if operation=="Unlink" {
                if let Some(done)=self.ftp_staged_unlink(&path)? {return Ok(Value::Bool(done));}
            }
            let result=match operation {
                "MkDir"=>std::fs::create_dir(&path),
                "Unlink"=>std::fs::remove_file(&path),
                "RmDir"=>std::fs::remove_dir(&path),
                _=>unreachable!(),
            };
            return Ok(Value::Bool(result.is_ok()));
        }
        if operation == "Unlink" {
            if let Some(path) = self.schedule_destination(&root, &name)? {
                return Ok(Value::Bool(std::fs::remove_file(path).is_ok()));
            }
        }
        if let Some(path) = self.attachment_destination(&name)? {
            // mp_createFile(CREATE_ALWAYS) calls Unlink even for a new file.
            // A receipt has no permission to delete or truncate any archive.
            if operation == "Unlink" && self.letter_attachment.is_some() && !self.is_script_temp_file(&path) {
                self.check_receipt_path(&path)?;
                return Ok(Value::Bool(false));
            }
            if !self.attachment_write_allowed && !self.is_script_temp_file(&path)
                && !(operation == "MkDir" && self.letter_attachment.is_some()) {
                return Err("attachment changes require authenticated registration".into());
            }
            let result = match operation {
                "MkDir" => std::fs::create_dir(&path),
                "Unlink" => std::fs::remove_file(&path),
                "RmDir" => std::fs::remove_dir(&path),
                _ => unreachable!(),
            };
            if operation == "Unlink" && result.is_ok() {
                self.temp_commands.borrow_mut().forget(&path);
            }
            return Ok(Value::Bool(result.is_ok()));
        }
        if operation == "MkDir" {
            if let Some(path) = self.deletion_destination(&root, &name)? {
                return Ok(Value::Bool(std::fs::create_dir(&path).is_ok()));
            }
            // The audio recorder uses a configured local SMB share rather
            // than data_root.  kodweb permits only this fixed archive share
            // for createAudioPath.  Keep the compatibility exception narrow:
            // one loopback/local host, the AudioArchive share, and no parent
            // traversal.  Other external paths remain rejected below.
            if let Some(path) = audio_archive_path(&name) {
                return Ok(Value::Bool(std::fs::create_dir(&path).is_ok()));
            }
        }
        let relative = log_relative(&root, &name).ok_or_else(|| {
            format!(
                "{operation} is only supported inside data_root/log; requested={name}; root={}",
                root.display()
            )
        })?;
        let destination = self.log_destination(&root, &relative)?;
        let _guard = crate::runtime_logs::write_guard();
        #[cfg(windows)]
        self.last_log.get_mut().take();
        let result = match operation {
            "MkDir" => std::fs::create_dir(&destination),
            "RmDir" => std::fs::remove_dir(&destination),
            "Unlink" => {
                std::fs::remove_file(&destination)
            }
            _ => unreachable!(),
        };
        drop(_guard);
        // Native MkDir wraps mkdir and returns false on failure.
        // A missing Unlink target is likewise a normal unsuccessful operation.
        if let Err(ref e) = result {
            if !matches!(
                e.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
            ) {
                crate::runtime_logs::error("KS log operation", &format!("{operation} {name} -> {}: {e}", destination.display()));
            }
        }
        Ok(Value::Bool(result.is_ok()))
    }
}

fn audio_archive_path(name: &str) -> Option<PathBuf> {
    let raw = name.trim_end_matches(['\\', '/']);
    let parts: Vec<_> = raw
        .trim_start_matches(['\\', '/'])
        .split(['\\', '/'])
        .collect();
    if parts.len() < 3 || parts.iter().any(|part| *part == ".." || part.is_empty()) {
        return None;
    }
    let host = parts[0].to_ascii_lowercase();
    let local_name = std::env::var("COMPUTERNAME").unwrap_or_default().to_ascii_lowercase();
    if !matches!(host.as_str(), "127.0.0.1" | "localhost") && host != local_name {
        return None;
    }
    if !parts[1].eq_ignore_ascii_case("AudioArchive") {
        return None;
    }
    Some(PathBuf::from(name))
}

#[cfg(test)]
mod audio_archive_tests {
    use super::audio_archive_path;

    #[test]
    fn accepts_loopback_audio_archive_only() {
        assert!(audio_archive_path(r"\\127.0.0.1\AudioArchive\2026\1\A29-654_2026").is_some());
        assert!(audio_archive_path(r"\\localhost\AudioArchive\2026\1\A29-654_2026").is_some());
        assert!(audio_archive_path(r"\\127.0.0.1\OtherShare\2026").is_none());
        assert!(audio_archive_path(r"\\127.0.0.1\AudioArchive\..\other").is_none());
        assert!(audio_archive_path(r"\\remote-host\AudioArchive\2026\1").is_none());
    }
}
