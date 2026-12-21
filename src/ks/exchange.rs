//! Scoped file exchange for the stored court-transfer scripts.
use super::*;
use std::{
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
#[path = "exchange_archive.rs"]
mod archive;
#[path = "exchange_ftp.rs"]
mod ftp;
#[path = "exchange_mail.rs"]
mod mail;
#[path = "mail_object.rs"]
pub(super) mod mail_object;
#[path = "exchange_network.rs"]
mod network;
#[path = "exchange_pkg.rs"]
mod pkg;
#[path = "exchange_receipt.rs"]
mod receipt;
pub(super) use receipt::component as valid_component;
#[path = "exchange_wire.rs"]
mod wire;
static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct Access {
    pub request: bool,
    pub join_mode: Option<&'static str>,
    pub scheduled: bool,
    work: Option<PathBuf>,
    roots: Vec<PathBuf>,
    destinations: Vec<PathBuf>,
    archiver: Option<PathBuf>,
    local_codecs: [bool; 2],
    backup: Option<PathBuf>,
    receipts: receipt::Receipts,
    network: network::State,
    transfer_id: String,
    receive: bool,
}
impl Access {
    fn cleanup_files(&mut self) -> Result<(), String> {
        // Revoke the scope even when another program prevents removal of a file.
        self.roots.clear();
        self.destinations.clear();
        self.local_codecs = [false; 2];
        self.receive = false;
        self.transfer_id.clear();
        self.archiver = None;
        self.backup = None;
        self.receipts = Default::default();
        self.network = network::State::default();
        if let Some(work) = self.work.take() {
            if !std::fs::symlink_metadata(&work)
                .map_err(|e| e.to_string())?
                .is_dir()
                || work.canonicalize().map_err(|e| e.to_string())? != work
            {
                return Err("Exchange workspace changed during transfer".into());
            }
            for entry in std::fs::read_dir(&work).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                // The FTP receiver recreates its staging directory after
                // import. Only remove its own flat files, never follow links.
                if entry.file_name() == "ftpswap"
                    && entry.file_type().map_err(|e| e.to_string())?.is_dir()
                    && entry.path().canonicalize().map_err(|e| e.to_string())? == entry.path()
                {
                    for f in std::fs::read_dir(entry.path()).map_err(|e| e.to_string())? {
                        let f = f.map_err(|e| e.to_string())?;
                        if !f.file_type().map_err(|e| e.to_string())?.is_file()
                            || !packet_name(&f.file_name().to_string_lossy())
                        {
                            return Err("Unexpected FTP workspace entry".into());
                        }
                        std::fs::remove_file(f.path()).map_err(|e| e.to_string())?;
                    }
                    std::fs::remove_dir(entry.path()).map_err(|e| e.to_string())?;
                    continue;
                }
                if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                    return Err("Unexpected directory in exchange workspace".into());
                }
                std::fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
            }
            std::fs::remove_dir(work).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub(super) fn abort(&mut self) {
        // Fatal host errors/cancellation bypass KS finally. Drop connections
        // without POP3 QUIT, so uncommitted deletions are not acknowledged.
        if let Err(e) = self.cleanup_files() {
            crate::runtime_logs::error("exchange cleanup", &e);
        }
    }
}

/// The caller supplies the dispatcher target, never a script-mutable Request.
pub(super) fn scheduled_target(scheduled: bool, catalog: &str, target: &str) -> bool {
    scheduled
        && catalog.trim_end_matches('/') == "/20a"
        && matches!(
            target.to_ascii_lowercase().as_str(),
            "/20a/~senddocsauto" | "/20a/~senddocsautoget"
        )
}

// The KS sources spell the same directory as SwapGet and swapget.
// Resolve only the first, known component. Never fold arbitrary filenames
// or select between two case aliases on a case-sensitive filesystem.
fn checked_root(base: &Path, child: &str) -> Result<PathBuf, Fault> {
    let requested = base.join(child);
    let dir = if requested.exists() {
        requested
    } else {
        let mut aliases = std::fs::read_dir(base)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter(|p| p.file_name().eq_ignore_ascii_case(child));
        match aliases.next() {
            Some(e) if aliases.next().is_none() => e.path(),
            Some(_) => return Err("Ambiguous exchange directory".into()),
            None => {
                std::fs::create_dir(&requested).map_err(|e| e.to_string())?;
                requested
            }
        }
    };
    let root = dir.canonicalize().map_err(|e| e.to_string())?;
    if !root.is_dir()
        || root.parent() != Some(base)
        || !root
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(child))
        || !dir.symlink_metadata().map_err(|e| e.to_string())?.is_dir()
    {
        return Err("Unexpected exchange directory".into());
    }
    Ok(root)
}
fn resolved(base: &Path, name: &str, work: &Path, backup: Option<&Path>) -> PathBuf {
    let path = super::super::path::script_path(name);
    let root = super::super::path::script_path(&base.to_string_lossy());
    let path = Path::new(&root).join(path);
    let Ok(rel) = path.strip_prefix(&root) else {
        return path;
    };
    let mut parts = rel.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return path;
    };
    for known in work.parent().into_iter().chain(backup) {
        if known
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(first))
        {
            return PathBuf::from(super::super::path::script_path(&known.to_string_lossy()))
                .join(parts.as_path());
        }
    }
    path
}
fn codec_slot(name: &str) -> Option<usize> {
    ["packer.exe", "7za.exe"]
        .iter()
        .position(|n| name.eq_ignore_ascii_case(n))
}
fn scratch_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && codec_slot(name).is_none()
}
fn workspace_path(base: &Path, name: &str) -> Option<(&'static str, Option<String>)> {
    let text = super::super::path::script_path(&super::super::path::file_name(base, name));
    let raw = super::super::path::script_path(&base.to_string_lossy());
    let mut path = Path::new(&text)
        .strip_prefix(Path::new(&raw))
        .ok()?
        .components();
    let Component::Normal(part) = path.next()? else {
        return None;
    };
    let subdir = match part.to_str()?.to_ascii_lowercase().as_str() {
        "swapsend" => "swapsend",
        "swapget" => "swapget",
        _ => return None,
    };
    let leaf = match path.next() {
        Some(Component::Normal(n)) => Some(n.to_str()?.to_owned()),
        None => None,
        _ => return None,
    };
    path.next().is_none().then_some((subdir, leaf))
}

fn packet_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && (lower.ends_with(".7z")
            || lower.ends_with(".pkg")
            || lower.rsplit_once(".7z.").is_some_and(|(_, n)| {
                n.len() >= 3
                    && n.bytes().all(|b| b.is_ascii_digit())
                    && n.parse::<u32>().is_ok_and(|n| n > 0)
            }))
}

fn property(value: &Value, name: &str) -> Result<Value, Fault> {
    match value {
        Value::Object(o) | Value::ReadOnlyObject(o) | Value::Array(o) => {
            Ok(o.borrow().get(name).cloned().unwrap_or(Value::Null))
        }
        _ => Err("Exchange settings must be an object".into()),
    }
}
fn directory(base: &Path, name: &str) -> Result<PathBuf, Fault> {
    if name.trim().is_empty() {
        return Err("Не задан каталог обмена".into());
    }
    let path = base.join(super::super::path::script_path(name));
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Каталог обмена содержит ..".into());
    }
    let path = path
        .canonicalize()
        .map_err(|e| format!("Каталог обмена {}: {e}", path.display()))?;
    if !path.is_dir() {
        return Err("Путь обмена не является каталогом".into());
    }
    Ok(path)
}
impl Runtime<'_> {
    pub(super) fn exchange_xml_limit(&self) -> usize {
        if self.exchange_access.work.is_some() {
            64 * 1024 * 1024
        } else {
            4 * 1024 * 1024
        }
    }
    /// Open the specific workspace that KS requested. No writes to a server
    /// directory are authorized by a path alone. Require a trusted job and
    /// the settings on the receiver which is creating this directory.
    pub(super) fn exchange_mkdir(
        &mut self,
        base: &Path,
        name: &str,
    ) -> Result<Option<bool>, Fault> {
        if !self.may_start_transfer() {
            return Ok(None);
        }
        let Some((subdir, leaf)) = workspace_path(base, name) else {
            return Ok(None);
        };
        let Some(leaf) = leaf.filter(|s| scratch_name(s)) else {
            return Ok(None);
        };
        let exchange = self.get("this")?;
        if !matches!(&exchange, Value::Object(_))
            || property(&exchange, "rootPath")?.text() != subdir
            || workspace_path(base, &property(&exchange, "fullPath")?.text())
                != Some((subdir, Some(leaf.clone())))
        {
            return Ok(None);
        }
        // A script can catch an error and continue with the next recipient.
        // Never propagate a connection or a directory grant across init calls.
        if self.exchange_access.work.is_some() {
            self.exchange_access.cleanup_files()?;
        }
        let exchange = &exchange;
        let settings = property(exchange, "settings")?;
        // Manual jobs receive the selected destination through the same
        // principal as the stock KS job, not an injected function argument.
        let selected = if self.scheduled_request && self.exchange_access.join_mode == Some("11") {
            let args = property(&self.get("mp_g_ascJobPrincipal")?, "ascJobArgs")?;
            let id = property(&args, &self.get("NM_SELECT")?.text())?.text();
            if id.is_empty() {
                return Err("Exchange destination missing".into());
            }
            Some(id)
        } else {
            // The sending loop passes (recipient, settings, ...) to a
            // callback. Check ownership, not the caller or parameter name.
            if subdir == "swapsend" {
                let selected = self.calls.iter().rev().find_map(|frame| {
                    let values = frame.arguments.object();
                    let values = values.borrow();
                    if !equal(values.get("1")?, &settings) {
                        return None;
                    }
                    let id = values.get("0")?;
                    matches!(id, Value::String(_) | Value::Number(_)).then(|| id.text())
                });
                Some(selected.ok_or("No selected exchange recipient")?)
            } else {
                None
            }
        };
        let single = property(&settings, "settings")?;
        let transport = property(&single, "nm_exchange_type")?.text();
        if !matches!(transport.as_str(), "file" | "email" | "ftp") {
            return Err("Неизвестный транспорт обмена".into());
        }
        let root = subdir;
        let archiver = archive::find_archiver(base);
        let inbox = if root == "swapget" && transport == "file" {
            Some(directory(base, &property(&single, "popserver")?.text())?)
        } else {
            None
        };
        let courts = property(&settings, "courts")?;
        let count = property(&courts, "length")?.number()? as usize;
        let mut destinations = Vec::new();
        let mut recipients = Vec::new();
        for i in 0..count {
            if root == "swapget" {
                break;
            }
            let court = property(&courts, &i.to_string())?;
            if selected.as_ref().is_some_and(|id| {
                property(&court, "oid")
                    .map(|v| v.text() != *id)
                    .unwrap_or(true)
            }) {
                continue;
            }
            let name = property(&court, "email")?.text();
            if !name.is_empty() {
                if transport == "file" {
                    destinations.push(directory(base, &name)?);
                } else {
                    recipients.push(name);
                }
            }
        }
        if root == "swapsend" && destinations.is_empty() && recipients.is_empty() {
            return Err("Не задан доступный каталог выбранного суда".into());
        }
        let parent = checked_root(base, root)?;
        let work = parent.join(&leaf);
        let backup = checked_root(base, "BackUp")?;
        let mut roots = destinations.clone();
        roots.extend(inbox.iter().cloned());
        // Never allow a configured inbox/outbox to swallow the database,
        // backup area or another transfer's staging directory.
        for dir in &roots {
            if base.starts_with(dir)
                || [&parent, &backup]
                    .iter()
                    .any(|p| p.starts_with(dir) || dir.starts_with(p))
                || dir
                    .strip_prefix(base)
                    .ok()
                    .and_then(|p| p.components().next())
                    .is_some_and(|part| {
                        ["swapget", "swapsend"]
                            .iter()
                            .any(|s| part.as_os_str().eq_ignore_ascii_case(s))
                    })
            {
                return Err("Exchange folder overlaps a protected directory".into());
            }
        }
        roots.push(work.clone());
        if subdir == "swapget" {
            roots.push(backup.clone());
        }
        let lease = inbox
            .as_deref()
            .map(network::acquire_directory)
            .transpose()?;
        let config = if transport == "file" {
            None
        } else {
            Some(network::configure(&transport, &single, recipients)?)
        };
        // No per-request directory or transfer capability until validation succeeds.
        match std::fs::create_dir(&work) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(Some(false)),
            Err(e) => return Err(e.to_string().into()),
        }
        self.exchange_access.receive = subdir == "swapget";
        self.document_write_allowed = true;
        self.exchange_access.work = Some(work.clone());
        self.exchange_access.backup = Some(backup);
        self.exchange_access.network = network::State::default();
        self.exchange_access.network.config = config;
        self.exchange_access.network.lease = lease;
        self.exchange_access.receipts.inbox = inbox;
        self.exchange_access.local_codecs = [false; 2];
        self.exchange_access.roots = roots;
        self.exchange_access.destinations = destinations;
        self.exchange_access.archiver = archiver;
        self.exchange_access.transfer_id = format!(
            "{}-{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos(),
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        Ok(Some(true))
    }
    fn may_start_transfer(&self) -> bool {
        self.scheduled_request && self.exchange_access.scheduled
    }
    /// A directory probe must not expose a listing of another worker's files.
    pub(super) fn exchange_probe(&self, base: &Path, name: &str) -> Result<Option<PathBuf>, Fault> {
        if !self.may_start_transfer() {
            return Ok(None);
        }
        let Some((subdir, child)) = workspace_path(base, name) else {
            return Ok(None);
        };
        let root = checked_root(base, subdir)?;
        if let Some(leaf) = child {
            if !scratch_name(&leaf) || self.in_exchange_workspace() {
                return Ok(None);
            }
            let dir = root.join(leaf);
            if dir.symlink_metadata().is_ok_and(|m| m.is_dir())
                && dir.canonicalize().ok().as_ref() == Some(&dir)
            {
                return Ok(Some(dir));
            }
            return Err(Fault::api(672, "Directory not found"));
        }
        Ok(Some(root))
    }
    /// Only the two local archive capabilities can be copied into a private
    /// workspace. Their tokens have no file contents or executable payload.
    pub(super) fn codec_path(&self, base: &Path, name: &str) -> Option<(PathBuf, usize, bool)> {
        let work = self.exchange_access.work.as_ref()?;
        let norm = super::super::path::script_path(&super::super::path::file_name(base, name));
        let p = resolved(base, &norm, work, None);
        let parent = p.parent()?;
        let source = work.parent()?;
        let local = parent == Path::new(&super::super::path::script_path(&work.to_string_lossy()));
        if !local
            && parent != Path::new(&super::super::path::script_path(&source.to_string_lossy()))
        {
            return None;
        }
        let leaf = p.file_name()?.to_str()?;
        let slot = codec_slot(leaf)?;
        Some((if local { work } else { source }.join(leaf), slot, local))
    }
    pub(super) fn codec_present(&self, slot: usize, local: bool) -> bool {
        (!local || self.exchange_access.local_codecs[slot])
            && (slot == 0
                || self
                    .exchange_access
                    .archiver
                    .as_ref()
                    .is_some_and(|p| p.is_file()))
    }
    pub(super) fn codec_stream(
        &mut self,
        file: &super::file_access::ReadFile,
        method: &str,
        values: &[Value],
    ) -> Result<Option<Value>, Fault> {
        if !file.properties.borrow().contains_key("\0codec") {
            return Ok(None);
        }
        let work = self
            .exchange_access
            .work
            .as_deref()
            .ok_or("Archive workspace closed")?;
        let slot = file
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(codec_slot)
            .ok_or("Unknown codec")?;
        let parent = file.path.parent();
        if !(parent == work.parent() || parent == Some(work))
            || !self.codec_present(slot, parent == Some(work))
            || !file.is_open()?
        {
            return Err(Fault::api(7002, "File closed"));
        }
        match (method, values) {
            ("length", []) => Ok(Some(Value::integer(0))),
            ("reset", []) => Ok(Some(Value::Null)),
            ("copyTo", [Value::LogFile(dst)]) if parent == work.parent() => {
                let path = dst
                    .publication
                    .as_ref()
                    .ok_or("Expected local codec destination")?
                    .borrow_mut()
                    .take()
                    .ok_or("File closed")?;
                if self.exchange_tool_slot(&path) != Some(slot)
                    || self.exchange_access.local_codecs[slot]
                {
                    return Err("Archive codec destination does not match its source".into());
                }
                self.exchange_access.local_codecs[slot] = true;
                Ok(Some(Value::Bool(true)))
            }
            _ => Err(Fault::api(
                7002,
                "Archive executable is not a readable file",
            )),
        }
    }
    pub(super) fn exchange_path(
        &self,
        name: &str,
        file_write: bool,
    ) -> Result<Option<PathBuf>, Fault> {
        let Some(work) = self.exchange_access.work.as_deref() else {
            return Ok(None);
        };
        let base = Path::new(
            self.data_root
                .as_deref()
                .ok_or("Exchange data root missing")?,
        );
        let name = super::super::path::script_path(name);
        if Path::new(&name)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err("Exchange path contains parent traversal".into());
        }
        let path = resolved(base, &name, work, self.exchange_access.backup.as_deref());
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("Exchange path contains parent traversal".into());
        }
        for root in &self.exchange_access.roots {
            let spelling = PathBuf::from(super::super::path::script_path(&root.to_string_lossy()));
            let Ok(relative) = path.strip_prefix(&spelling) else {
                continue;
            };
            if !root.symlink_metadata().is_ok_and(|m| m.is_dir())
                || root.canonicalize().ok().as_ref() != Some(root)
            {
                return Err("Exchange root changed during transfer".into());
            }
            let relative = self.exchange_access.transfer_relative(root, relative)?;
            let mut checked = root.clone();
            for component in relative.components() {
                if component == Component::CurDir {
                    continue;
                }
                let Component::Normal(part) = component else {
                    return Err("Invalid exchange path component".into());
                };
                if !receipt::component(part) {
                    return Err("Invalid exchange path component".into());
                }
                checked.push(part);
                match std::fs::symlink_metadata(&checked) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err("Exchange symlinks are not supported".into());
                        }
                        let resolved = checked.canonicalize().map_err(|e| e.to_string())?;
                        if !resolved.starts_with(root) || resolved.parent() != checked.parent() {
                            return Err("Exchange path escapes configured directory".into());
                        }
                        checked = resolved;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.to_string().into()),
                }
            }
            if file_write
                && !checked.extension().is_some_and(|e| {
                    ["xml", "7z", "pkg"]
                        .iter()
                        .any(|s| e.eq_ignore_ascii_case(s))
                })
                && !checked
                    .file_name()
                    .is_some_and(|n| packet_name(&n.to_string_lossy()))
            {
                return Err("Exchange files must be XML, 7z or pkg".into());
            }
            self.exchange_access
                .validate_transfer_path(root, &checked)?;
            return Ok(Some(checked));
        }
        Ok(None)
    }
    /// Unlink can revoke a virtual tool inside the current workspace.
    /// No host executable is ever copied or removed. Only closing that exact
    /// workspace completes a successful network transfer. On cancellation
    /// abort() drops the transport without acknowledging pending deletions.
    pub(super) fn exchange_release(&mut self, op: &str, name: &str) -> Result<Option<bool>, Fault> {
        if self.exchange_access.work.is_none()
            || !(op == "RmDir"
                || (op == "Unlink"
                    && Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))))
        {
            return Ok(None);
        }
        let Some(path) = self.exchange_path(name, false)? else {
            return Ok(None);
        };
        if op == "Unlink" {
            let Some(slot) = self.exchange_tool_slot(&path) else {
                return Ok(None);
            };
            return Ok(Some(std::mem::take(
                &mut self.exchange_access.local_codecs[slot],
            )));
        }
        if self.exchange_access.work.as_ref() != Some(&path) {
            return Ok(None);
        }
        let network_result = network::finish(&mut self.exchange_access);
        let files_result = self.exchange_access.cleanup_files();
        network_result?;
        files_result?;
        Ok(Some(true))
    }
    pub(super) fn in_exchange_workspace(&self) -> bool {
        self.exchange_access.work.is_some()
    }

    fn exchange_tool_slot(&self, path: &Path) -> Option<usize> {
        let work = self.exchange_access.work.as_deref()?;
        if path.parent() != Some(work) {
            return None;
        }
        let name = path.file_name()?.to_str()?;
        codec_slot(name)
    }

    /// Both File(OPEN_EXISTING) and Shell.Execute see the same virtual tools.
    pub(super) fn exchange_tool_available(&self, path: &Path) -> bool {
        self.exchange_tool_slot(path)
            .is_some_and(|slot| self.codec_present(slot, true))
    }

    /// Interpret the file-archive operations accepted by the KS host. The
    /// executable and the switches are chosen by the codec, never by KS.
    pub(super) fn exchange_archive_command(
        &mut self,
        words: &[String],
        values: &[Value],
    ) -> Result<Value, Fault> {
        let access = &self.exchange_access;
        let work = access.work.as_deref().ok_or("Exchange workspace missing")?;
        let cwd = match values.get(1) {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) if s.borrow().is_empty() => false,
            Some(value @ (Value::String(_) | Value::FilePath(_))) => {
                if self.exchange_path(&value.text(), false)?.as_deref() != Some(work) {
                    return Err("Archive working directory is outside the current exchange".into());
                }
                true
            }
            _ => return Err(Fault::api(7002, "Type mismatch")),
        };
        for stream in values.iter().skip(2) {
            match stream {
                Value::Null => {}
                Value::ReadStream(s) if s.borrow().virtual_text => {}
                _ => return Err(Fault::api(7002, "Type mismatch")),
            }
        }
        // Resolve only the parent: a wildcard mask is not an OS file name.
        let operand = |s: &str| -> Result<String, Fault> {
            let normalized = super::super::path::script_path(s);
            let path = Path::new(&normalized);
            if path.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err("Archive operand contains parent traversal".into());
            }
            let leaf = path
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or("Invalid archive operand")?;
            let parent = path.parent().ok_or("Archive operand has no parent")?;
            if parent.as_os_str().is_empty() {
                if !cwd {
                    return Err("Relative archive operand requires a working directory".into());
                }
            } else if self
                .exchange_path(&parent.to_string_lossy(), false)?
                .as_deref()
                != Some(work)
            {
                return Err("Archive operand is outside the current exchange".into());
            }
            Ok(leaf.to_owned())
        };
        let [program, operation, operands @ ..] = words else {
            return Err("Unrecognized file archive operation".into());
        };
        let tool = operand(program)?;
        if !self.exchange_tool_available(&work.join(&tool)) {
            return Err("Unsupported or unavailable archive codec".into());
        }
        // A volume is requested by the invocation, never implicitly by
        // the current user's choice on a different form. Parse the one
        // supported switch into bytes. The OS sees no user-supplied option.
        let (volume_bytes, operands) = match operands {
            [option, rest @ ..] if operation == "a" && option.starts_with("-v") => {
                (Some(archive::volume_size(&option[2..])?), rest)
            }
            rest => (None, rest),
        };
        let [target, tail @ ..] = operands else {
            return Err("Archive target missing".into());
        };
        let name = operand(target)?;
        let lower = name.to_ascii_lowercase();
        let pkg = tool.eq_ignore_ascii_case("packer.exe");
        if !packet_name(&name) || lower.ends_with(".pkg") != pkg {
            return Err("Archive name does not match the codec".into());
        }
        match (operation.as_str(), tail) {
            ("a", [mask]) if operand(mask)?.eq_ignore_ascii_case("*.xml") => {
                if !pkg && !lower.ends_with(".7z") {
                    return Err("An archive output must be a complete file name".into());
                }
                archive::pack(access, &name, volume_bytes).map_err(archive_error)?;
            }
            ("e", []) => {
                // The extraction backend validates packet sizes and every
                // unpacked name, including all members of a multi-part file.
                let path = self.exchange_path(&work.join(&name).to_string_lossy(), false)?;
                if path.as_deref().and_then(Path::parent) != Some(work) {
                    return Err("Invalid archive input".into());
                }
                // The last part received need not be the first archive volume.
                // Check all attachments and their part numbers before unpacking.
                if let Some(inbox) = access.network.inbox.as_ref() {
                    let (group, first) = inbox.archive(work, &name)?;
                    access.verify_backups(&first)?;
                    archive::unpack(access, &first).map_err(archive_error)?;
                    if let Some(inbox) = self.exchange_access.network.inbox.as_mut() {
                        inbox.accept(group);
                    }
                } else {
                    let index = network::match_ftp_packet(access, &name)?;
                    access.verify_backups(&name)?;
                    archive::unpack(access, &name).map_err(archive_error)?;
                    if let Some(index) = index {
                        self.exchange_access.network.accept(index);
                    }
                }
                self.exchange_access.accept_backups();
            }
            _ => return Err("Unsupported file archive operation".into()),
        }
        Ok(Value::Null)
    }
    pub(super) fn is_exchange_destination(&self, path: &Path) -> bool {
        self.exchange_access
            .destinations
            .iter()
            .any(|p| path.starts_with(p))
    }
    pub(super) fn exchange_work_file(&self, path: &Path) -> bool {
        self.exchange_access
            .work
            .as_ref()
            .is_some_and(|base| path != base && path.starts_with(base))
    }

    // An output directory accepts complete packets only. Validate paths
    // again at copy time, even for a file handle retained across jobs.
    pub(super) fn publish_exchange_file(
        &mut self,
        file: &super::file_access::ReadFile,
        destination: &Path,
        metadata: &std::fs::Metadata,
    ) -> Result<Value, Fault> {
        let source = self
            .exchange_path(&file.path.to_string_lossy(), false)?
            .ok_or("Exchange source outside work directory")?;
        let target = self
            .exchange_path(&destination.to_string_lossy(), true)?
            .ok_or("Exchange destination not configured")?;
        let backup = self.exchange_access.backup_target(&target);
        if !metadata.is_file()
            || source != file.path
            || target != destination
            || source.parent() != self.exchange_access.work.as_deref()
            || ![&source, &target].iter().all(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(packet_name)
            })
            || backup && source.file_name() != target.file_name()
            || !backup
                && !self
                    .exchange_access
                    .destinations
                    .iter()
                    .any(|p| Some(p.as_path()) == target.parent())
        {
            return Err(
                "File delivery requires a complete packet and a configured directory".into(),
            );
        }
        // A read followed by reset may already have populated the buffer.
        // Do not publish a suffix as though it were an entire packet.
        if let Some(input) = file.stream()? {
            let mut input = input.borrow_mut();
            if input.closed || input.position != 0 || input.data.len() as u64 != metadata.len() {
                return Err("File delivery requires the entire input".into());
            }
            archive::deliver(&source, &target).map_err(archive_error)?;
            input.position = input.data.len();
            input.copied_write_end = None;
        } else {
            if file.offset()?.unwrap_or(0) != 0 {
                return Err("File delivery requires the entire input".into());
            }
            archive::deliver(&source, &target).map_err(archive_error)?;
            file.set("\0offset", Value::String(metadata.len().to_string().into()))?;
        }
        if backup {
            self.exchange_access.note_backup(&source, target)?;
        }
        Ok(Value::Bool(true))
    }
}

// A codec can fail even when the KS call and all of its parameters were
// valid. Let the script report this I/O error. Cancellation must still abort
// the job without executing the script's success/acknowledgement path.
fn archive_error(error: Fault) -> Fault {
    match error {
        Fault::Host(text) if !crate::execution::cancelled() => {
            Fault::Script(Value::ScriptException(text.into()))
        }
        other => other,
    }
}
