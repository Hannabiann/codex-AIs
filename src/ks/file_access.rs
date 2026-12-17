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
    pub path: PathBuf,
    pub properties: super::Object,
}
impl ReadFile {
    pub fn new(path: PathBuf) -> Rc<Self> {
        Rc::new(Self {path,properties:Rc::new(RefCell::new(std::collections::HashMap::from([
            ("CharSet".into(),Value::String("windows-1251".into())),
            ("\0stream".into(),Value::Null),
        ])))})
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
        if let Some(stream) = self.stream()? {
            stream.borrow_mut().closed = true;
        }
        self.set("\0offset", Value::Null)?;
        Ok(())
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

    pub(super) fn open_file(&self, name: &str, create: bool) -> Result<Value, Fault> {
        let root = self.file_root()?;
        if self.maintenance_allowed {
            let entry = if create {
                self.package_entry(&root, name)?
            } else {
                self.package_file(&root, name)?
            };
            if let Some(stream) = entry { return Ok(stream); }
        }
        if let Some((path, writable)) = request_file::resolve(&root, name, create)? {
            if writable {
                let file = std::fs::OpenOptions::new().read(true).write(true).truncate(create)
                    .open(&path).map_err(|e| script_io("Settings file", &path, e))?;
                return Ok(Value::LogFile(WriteFile::new(name, file)));
            }
            std::fs::metadata(&path).map_err(|e| script_io("Settings file", &path, e))?;
            return Ok(Value::File(ReadFile::new(path)));
        }
        if let Some(path) = self.bras_file_path(name, create)? {
            if create {
                let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true)
                    .open(&path).map_err(|e| script_io("BRAS", &path, e))?;
                return Ok(Value::LogFile(WriteFile::new(name, file)));
            }
            std::fs::metadata(&path).map_err(|e| script_io("BRAS", &path, e))?;
            return Ok(Value::File(ReadFile::new(path)));
        }
        if let Some(path) = self.exchange_path(name, create)? {
            if create && self.is_exchange_destination(&path) {
                if path.exists() {
                    return Err(Fault::Script(Value::ScriptException("Файл доставки уже существует".into())));
                }
                return Ok(Value::LogFile(WriteFile::publication(name, path)));
            }
            if create {
                let file=std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true)
                    .open(&path).map_err(|e|script_io("Exchange",&path,e))?;
                return Ok(Value::LogFile(WriteFile::new(name,file)));
            }
            if self.exchange_tool_available(&path) {
                let file = ReadFile::new(path);
                file.set("\0stream", InputStream::value(&[]))?;
                return Ok(Value::File(file));
            }
            std::fs::metadata(&path).map_err(|e|script_io("Exchange",&path,e))?;
            return Ok(Value::File(ReadFile::new(path)));
        }
        if create {
            if let Some(destination) = self.schedule_destination(&root, name)? {
                let file = std::fs::OpenOptions::new().read(true).write(true)
                    .create(true).truncate(true).open(&destination)
                    .map_err(|e|script_io("Schedule",&destination,e))?;
                return Ok(Value::LogFile(WriteFile::new(name, file)));
            }
        }
        if let Some(path) = self.attachment_destination(name)? {
            if create {
                if self.letter_attachment.is_some() && !self.is_script_temp_file(&path) {
                    let staged = self.stage_receipt(&path)?;
                    let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true)
                        .open(&staged).map_err(|e| script_io("Receipt", &path, e))?;
                    return Ok(Value::LogFile(WriteFile::new(name, file)));
                }
                if !self.attachment_write_allowed && !self.is_script_temp_file(&path) {
                    return Err("attachment writes require authenticated registration".into());
                }
                let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true)
                    .open(&path).map_err(|e| script_io("Attachment",&path,e))?;
                return Ok(Value::LogFile(WriteFile::new(name, file)));
            }
            let _ = std::fs::metadata(&path).map_err(|e|script_io("Attachment",&path,e))?;
            return Ok(Value::File(ReadFile::new(path)));
        }
        if create {
            if let Some(path) = self.deletion_destination(&root, name)? {
                if !path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("kod"))
                {
                    return Err("Deletion archive requires .kod".into());
                }
                let path=crate::db::writer::cascade::archive(&path)?.unwrap_or(path);
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&path)
                    .map_err(|e| script_io("Deletion archive", &path, e))?;
                return Ok(Value::LogFile(WriteFile::new(name, file)));
            }
        }
        if let Some(relative) = log_relative(&root, name) {
            if self.log_root.is_some() || create {
                let _guard = crate::runtime_logs::write_guard();
                let destination = self.log_destination(&root, &relative)?;
                // Probes and listings refer to the same directory as log writes.
                // No source log directory is required, and none is created.
                let open = || std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(create)
                    .truncate(create)
                    .open(&destination)
                    .map_err(|e| script_io("log File", &destination, e));
                let file = if create {
                    open()?
                } else {
                    let meta = std::fs::metadata(&destination)
                        .map_err(|e| script_io("log File", &destination, e))?;
                    if meta.is_dir() {
                        return Ok(Value::File(ReadFile::new(destination)));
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
                let stream = WriteFile::log(name, destination, file);
                #[cfg(windows)]
                self.last_log.replace(Some(stream.clone()));
                return Ok(Value::LogFile(stream));
            }
        }
        if create {
            return Err(format!(
                "File creation outside configured log directory is not implemented: {name}"
            )
            .into());
        }
        let path = root.join(name.replace('\\', "/"));
        let path = crate::db::writer::cascade::archive_read(&path).unwrap_or(path);
        let path = path
            .canonicalize()
            .map_err(|e| script_io("File", &path, e))?;
        if !path.starts_with(&root) {
            // Settings forms probe existing exchange directories before a
            // transfer has acquired its file-access scope. A metadata-only
            // handle allows existence/isDirectory checks, but cannot list,
            // read or write anything in that directory.
            if path.is_dir() {
                return Ok(Value::DirectoryProbe(path));
            }
            return Err(Fault::Script(Value::String(format!(
                "File outside data root: resolved={}, root={}",
                path.display(),
                root.display()
            ).into())));
        }
        Ok(Value::File(ReadFile::new(path)))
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
        if let Some(path) = self.bras_file_path(&name, operation == "Unlink")? {
            return match operation {
                "MkDir" => Ok(Value::Bool(std::fs::create_dir(&path).is_ok())),
                "Unlink" => Ok(Value::Bool(std::fs::remove_file(&path).is_ok())),
                _ => Err("BRAS handoff does not remove directories".into()),
            };
        }
        if let Some(result) = self.exchange_release(operation, &name)? {
            return Ok(Value::Bool(result));
        }
        if let Some(path) = self.exchange_path(&name, operation == "Unlink")? {
            // CREATE_ALWAYS calls Unlink first. Never discard a concurrent
            // delivery, even if the sender has selected the same name.
            if self.is_exchange_destination(&path) {
                return Ok(Value::Bool(false));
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
            return Ok(Value::Bool(result.is_ok()));
        }
        if operation == "MkDir" {
            if let Some(path) = self.deletion_destination(&root, &name)? {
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
