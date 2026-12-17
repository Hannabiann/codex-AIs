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
#[path = "exchange_network.rs"]
mod network;
#[path = "exchange_pkg.rs"]
mod pkg;
#[path = "exchange_wire.rs"]
mod wire;
static SERIAL: AtomicU64 = AtomicU64::new(0);


#[derive(Default)]
pub(super) struct Access {
    pub request: bool,
    pub join_mode: Option<&'static str>,
    pub reserved: bool,
    pub scheduled: bool,
    work: Option<PathBuf>,
    roots: Vec<PathBuf>,
    destinations: Vec<PathBuf>,
    archiver: Option<PathBuf>,
    local_codecs: [bool; 2],
    backup: Option<PathBuf>,
    network: network::State,
    packet_size: Option<usize>,
    transfer_id: String,
    auto_errors: Vec<String>,
}
impl Access {
    fn cleanup_files(&mut self) -> Result<(), String> {
        // Revoke the scope even when another program prevents removal of a file.
        self.roots.clear();
        self.destinations.clear();
        self.local_codecs = [false; 2];
        self.archiver = None;
        self.backup = None;
        self.network = network::State::default();
        if let Some(work) = self.work.take() {
            if !std::fs::symlink_metadata(&work).map_err(|e| e.to_string())?.is_dir()
                || work.canonicalize().map_err(|e| e.to_string())? != work
            {
                return Err("Exchange workspace changed during transfer".into());
            }
            for entry in std::fs::read_dir(&work).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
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
    scheduled && catalog.trim_end_matches('/') == "/20a"
        && matches!(target.to_ascii_lowercase().as_str(),
            "/20a/~senddocsauto" | "/20a/~senddocsautoget")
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
    pub(super) fn exchange_auto_court(&mut self, values: &[Value]) -> Result<Value, Fault> {
        if !self.exchange_access.scheduled || values.len() != 3 {
            return Err("Automatic court transfer requires a scheduled job".into());
        }
        let Value::Function(function) = self.get("autosend_court")? else {
            return Err("Automatic court callback missing".into());
        };
        let result = self.invoke(function, values.to_vec(), None, "autosend_court".into());
        if let Err(error) = result {
            // A cancelled job must stop. A failed destination must not prevent
            // the stock loop from sending to the remaining configured courts.
            if crate::execution::cancelled() { return Err(error); }
            let message = format!("court={}: {error}", values[0].text());
            let diagnostic = self.take_error_diagnostic();
            crate::runtime_logs::error_detail("scheduled court exchange", &message, &diagnostic);
            self.exchange_access.abort();
            self.exchange_access.auto_errors.push(message);
        }
        Ok(Value::Null)
    }
    pub(super) fn exchange_auto_finish(&mut self) -> Result<Value, Fault> {
        if !self.exchange_access.scheduled {
            return Err("Automatic exchange summary requires a scheduled job".into());
        }
        if self.exchange_access.auto_errors.is_empty() { return Ok(Value::Null); }
        Err(format!("Ошибки автоматической отправки: {}",
            std::mem::take(&mut self.exchange_access.auto_errors).join("; ")).into())
    }
    pub(super) fn exchange_xml_limit(&self) -> usize {
        if self.exchange_access.work.is_some() {
            64 * 1024 * 1024
        } else {
            4 * 1024 * 1024
        }
    }
    fn exchange_job(&self) -> bool {
        if self.exchange_access.scheduled { return true; }
        if !self.scheduled_request || self.path.trim_end_matches('/') != "/20a" {
            return false;
        }
        let Ok(Value::Object(p)) = self.get("mp_g_ascJobPrincipal") else {
            return false;
        };
        let p = p.borrow();
        let name = p.get("sJobUrlName").map(Value::text).unwrap_or_default();
        matches!(
            name.to_ascii_lowercase().as_str(),
            "~senddocsauto" | "~senddocsautoget"
        )
    }
    pub(super) fn exchange_begin_write(&mut self) -> Result<Value, Fault> {
        if !self.exchange_access.request && !self.exchange_job() {
            return Err("Изменения обмена требуют авторизованной отправки формы POST".into());
        }
        self.document_write_allowed = true;
        Ok(Value::Null)
    }
    pub(super) fn exchange_init(&mut self, values: &[Value]) -> Result<Value, Fault> {
        if !(1..=2).contains(&values.len()) {
            return Err("Exchange init expects exchanger[, court]".into());
        }
        if self.exchange_access.work.is_some() {
            return Err("An exchange workspace is already open".into());
        }
        let exchange = &values[0];
        // Manual jobs receive the selected destination through the same
        // principal as the stock KS job, not an injected function argument.
        let selected = if self.exchange_access.reserved
            && self.exchange_access.join_mode == Some("11")
        {
            let args = property(&self.get("mp_g_ascJobPrincipal")?, "ascJobArgs")?;
            let id = property(&args, &self.get("NM_SELECT")?.text())?.text();
            if id.is_empty() { return Err("Exchange destination missing".into()); }
            Some(id)
        } else {
            values.get(1).filter(|v| !v.text().is_empty()).map(Value::text)
        };
        self.exchange_begin_write()?;
        let settings = property(exchange, "settings")?;
        let single = property(&settings, "settings")?;
        let transport = property(&single, "nm_exchange_type")?.text();
        if !matches!(transport.as_str(), "file" | "email" | "ftp") {
            return Err("Неизвестный транспорт обмена".into());
        }
        self.exchange_access.packet_size =
            if transport == "email" && property(&single, "nm_allow_packet")?.text() == "1" {
                let kib = property(&single, "nm_packet_size")?
                    .text()
                    .parse::<usize>()
                    .map_err(|_| "Неверный размер почтовой части")?;
                if !(1..=131072).contains(&kib) {
                    return Err("Размер почтовой части должен быть от 1 до 131072 КиБ".into());
                }
                Some(kib * 1024)
            } else {
                None
            };
        let base = Path::new(
            self.data_root
                .as_deref()
                .ok_or("Exchange data root missing")?,
        )
        .canonicalize()
        .map_err(|e| e.to_string())?;
        let root = property(exchange, "rootPath")?.text();
        if !matches!(root.as_str(), "swapsend" | "swapget") {
            return Err("Unexpected exchange work root".into());
        }
        let archiver = archive::find_archiver(&base);
        let inbox = if root == "swapget" && transport == "file" {
            Some(directory(&base, &property(&single, "popserver")?.text())?)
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
                    destinations.push(directory(&base, &name)?);
                } else {
                    recipients.push(name);
                }
            }
        }
        if root == "swapsend" && destinations.is_empty() && recipients.is_empty() {
            return Err("Не задан доступный каталог выбранного суда".into());
        }
        let parent = base.join(&root);
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let parent = parent.canonicalize().map_err(|e| e.to_string())?;
        if parent.parent() != Some(base.as_path()) {
            return Err("Exchange work directory escapes data root".into());
        }
        let name = format!(
            "codex-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        let work = parent.join(&name);
        let backup = base.join("BackUp");
        std::fs::create_dir_all(&backup).map_err(|e| e.to_string())?;
        let backup = backup.canonicalize().map_err(|e| e.to_string())?;
        if backup.parent() != Some(base.as_path()) {
            return Err("Exchange backup directory escapes data root".into());
        }
        let mut roots = destinations.clone();
        roots.extend(inbox);
        roots.extend([work.clone(), backup.clone()]);
        let config = if transport == "file" {
            None
        } else {
            Some(network::configure(&transport, &single, recipients)?)
        };
        // No per-request directory or transfer capability until validation succeeds.
        std::fs::create_dir(&work).map_err(|e| e.to_string())?;
        self.exchange_access.work = Some(work.clone());
        self.exchange_access.backup = Some(backup);
        self.exchange_access.network = network::State::default();
        self.exchange_access.network.config = config;
        self.exchange_access.local_codecs = [true, archiver.is_some()];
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
        if transport == "email" {
            self.assign_member(
                exchange.clone(),
                "sendId".into(),
                Value::String(self.exchange_access.transfer_id.clone().into()),
            )?;
        }
        for (key, value) in [
            ("path", format!("{root}/{name}")),
            (
                "fullPath",
                super::super::path::script_path(&work.to_string_lossy()),
            ),
            ("zip", "7za.exe".into()),
            ("packer", "packer.exe".into()),
            ("zipExt", ".7z".into()),
            ("packerExt", ".pkg".into()),
        ] {
            self.assign_member(exchange.clone(), key.into(), Value::String(value.into()))?;
        }
        Ok(Value::Null)
    }
    pub(super) fn exchange_path(
        &self,
        name: &str,
        file_write: bool,
    ) -> Result<Option<PathBuf>, Fault> {
        if self.exchange_access.work.is_none() {
            return Ok(None);
        }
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
        let path = base.join(name);
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("Exchange path contains parent traversal".into());
        }
        for root in &self.exchange_access.roots {
            let spelling = PathBuf::from(super::super::path::script_path(&root.to_string_lossy()));
            let Ok(relative) = path.strip_prefix(&spelling) else {
                continue;
            };
            let mut checked = root.clone();
            for component in relative.components() {
                if component == Component::CurDir {
                    continue;
                }
                let Component::Normal(part) = component else {
                    return Err("Invalid exchange path component".into());
                };
                checked.push(part);
                match std::fs::symlink_metadata(&checked) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err("Exchange symlinks are not supported".into());
                        }
                        let resolved = checked.canonicalize().map_err(|e| e.to_string())?;
                        if !resolved.starts_with(root) {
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
            || !(op == "RmDir" || (op == "Unlink" && Path::new(name).extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))))
        {
            return Ok(None);
        }
        let Some(path) = self.exchange_path(name, false)? else { return Ok(None) };
        if op == "Unlink" {
            let Some(slot) = self.exchange_tool_slot(&path) else { return Ok(None) };
            return Ok(Some(std::mem::take(&mut self.exchange_access.local_codecs[slot])));
        }
        if self.exchange_access.work.as_ref() != Some(&path) { return Ok(None); }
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
        if path.parent() != Some(work) { return None; }
        let name = path.file_name()?.to_str()?;
        ["packer.exe", "7za.exe"].iter().position(|n| name.eq_ignore_ascii_case(n))
    }

    /// Both File(OPEN_EXISTING) and Shell.Execute see the same virtual tools.
    pub(super) fn exchange_tool_available(&self, path: &Path) -> bool {
        self.exchange_tool_slot(path).is_some_and(|slot| {
            self.exchange_access.local_codecs[slot]
                && (slot == 0 || self.exchange_access.archiver.as_ref().is_some_and(|p| p.is_file()))
        })
    }

    /// Interpret the file-archive operations accepted by the KS host. The
    /// executable and the switches are chosen by the codec, never by KS.
    pub(super) fn exchange_archive_command(
        &self,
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
            let leaf = path.file_name().and_then(|v| v.to_str()).ok_or("Invalid archive operand")?;
            let parent = path.parent().ok_or("Archive operand has no parent")?;
            if parent.as_os_str().is_empty() {
                if !cwd { return Err("Relative archive operand requires a working directory".into()); }
            } else if self.exchange_path(&parent.to_string_lossy(), false)?.as_deref() != Some(work) {
                return Err("Archive operand is outside the current exchange".into());
            }
            Ok(leaf.to_owned())
        };
        let [program, operation, target, tail @ ..] = words else {
            return Err("Unrecognized file archive operation".into());
        };
        let tool = operand(program)?;
        if !self.exchange_tool_available(&work.join(&tool)) {
            return Err("Unsupported or unavailable archive codec".into());
        }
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
                archive::pack(access, &name).map_err(archive_error)?;
            }
            ("e", []) => {
                // The extraction backend validates packet sizes and every
                // unpacked name, including all members of a multi-part file.
                let path = self.exchange_path(&work.join(&name).to_string_lossy(), false)?;
                if path.as_deref().and_then(Path::parent) != Some(work) {
                    return Err("Invalid archive input".into());
                }
                archive::unpack(access, &name).map_err(archive_error)?;
            }
            _ => return Err("Unsupported file archive operation".into()),
        }
        Ok(Value::Null)
    }
    pub(super) fn is_exchange_destination(&self, path: &Path) -> bool {
        self.exchange_access.destinations.iter().any(|p| path.starts_with(p))
    }

    // An output directory accepts complete packets only. Validate paths
    // again at copy time, even for a file handle retained across jobs.
    pub(super) fn publish_exchange_file(
        &self,
        file: &super::file_access::ReadFile,
        destination: &Path,
        metadata: &std::fs::Metadata,
    ) -> Result<Value, Fault> {
        let source = self.exchange_path(&file.path.to_string_lossy(), false)?
            .ok_or("Exchange source outside work directory")?;
        let target = self.exchange_path(&destination.to_string_lossy(), true)?
            .ok_or("Exchange destination not configured")?;
        if !metadata.is_file() || source != file.path || target != destination
            || source.parent() != self.exchange_access.work.as_deref()
            || ![&source, &target].iter().all(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(packet_name)
            })
            || !self.exchange_access.destinations.iter().any(|p| Some(p.as_path()) == target.parent())
        {
            return Err("File delivery requires a complete packet and a configured directory".into());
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
        Ok(Value::Bool(true))
    }
}

// A codec can fail even when the KS call and all of its parameters were
// valid. Let the script report this I/O error. Cancellation must still abort
// the job without executing the script's success/acknowledgement path.
fn archive_error(error: Fault) -> Fault {
    match error {
        Fault::Host(text) if !crate::execution::cancelled() =>
            Fault::Script(Value::ScriptException(text.into())),
        other => other,
    }
}
