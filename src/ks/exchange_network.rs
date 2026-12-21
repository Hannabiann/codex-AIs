//! Scoped network I/O for Mail and Shell streams. Transfer order, selection,
//! progress, XML import and linking are driven by the calling KS program.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
static RECEIVING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
pub(super) struct Lease(String);
impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut locks) = RECEIVING.get_or_init(Default::default).lock() {
            locks.remove(&self.0);
        }
    }
}
#[derive(Clone)]
pub(super) struct Config {
    pub kind: String,
    pub mail: mail::Settings,
    pub inbox: String,
    pub recipients: Vec<String>,
}
#[derive(Default)]
pub(super) struct State {
    pub config: Option<Config>,
    pub inbox: Option<Box<mail_object::Inbox>>,
    pub lease: Option<Lease>,
    commands: RefCell<Option<Rc<InputStream>>>,
    ftp: Option<ftp::Ftp>,
    pending: Vec<Download>,
    grouped: HashMap<String, Vec<String>>,
    aliases: HashMap<String, String>,
    directories: HashSet<String>,
    bytes: usize,
    pub(super) failed: bool,
}
pub(super) fn configure(
    kind: &str,
    single: &Value,
    recipients: Vec<String>,
) -> Result<Config, Fault> {
    let mail = mail::Settings {
        smtp: property(single, "smtpserver")?.text(),
        pop: property(single, "popserver")?.text(),
        from: property(single, "mail")?.text(),
        user: property(single, "loginmail")?.text(),
        password: property(single, "passmail")?.text(),
    };
    for value in [
        &mail.smtp,
        &mail.pop,
        &mail.from,
        &mail.user,
        &mail.password,
    ] {
        wire::clean(value)?;
    }
    Ok(Config {
        kind: kind.into(),
        inbox: mail.pop.clone(),
        mail,
        recipients,
    })
}
pub(super) fn acquire(config: &Config) -> Result<Lease, Fault> {
    let key = format!(
        "{}|{}|{}|{}",
        config.kind,
        if config.kind == "ftp" {
            &config.mail.from
        } else {
            &config.mail.pop
        },
        config.mail.user,
        config.inbox
    );
    acquire_key(key)
}

pub(super) fn acquire_directory(path: &Path) -> Result<Lease, Fault> {
    // The caller has resolved aliases and already checked the root.
    acquire_key(format!("file|{}", path.display()))
}

fn acquire_key(key: String) -> Result<Lease, Fault> {
    let mut locks = RECEIVING
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| "Блокировка приёма недоступна")?;
    if !locks.insert(key.clone()) {
        return Err("Приём из этого почтового ящика/каталога уже выполняется".into());
    }
    Ok(Lease(key))
}

struct Download {
    sources: Vec<(String, [u8; 32])>,
    digest: [u8; 32],
    requested: bool,
    unpacked: bool,
    linked: bool,
}

enum Command {
    List(String),
    Put(String, String),
    Get(String),
    Delete(String),
}
fn scope_error() -> Fault {
    Fault::api(678, "FTP command outside authorized transfer")
}
fn under(folder: &str, path: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder.trim_end_matches('/'))
            .is_some_and(|s| s.starts_with('/'))
}
impl Config {
    fn connect(&self) -> Result<ftp::Ftp, Fault> {
        ftp::Ftp::connect(&self.mail.from, &self.mail.user, &self.mail.password)
    }
    // Treat the credentials as opaque data, including spaces. Never pass a
    // command to a shell or use the credentials to connect to a different host.
    fn parse(&self, cmd: &str, receive: bool) -> Result<Command, Fault> {
        let raw = cmd
            .strip_prefix("\"curl.exe\" ")
            .or_else(|| cmd.strip_prefix("\"curl\" "))
            .and_then(|s| s.strip_prefix("--url \"ftp://"))
            .ok_or_else(scope_error)?;
        let (address, tail) = raw.split_once('"').ok_or_else(scope_error)?;
        let path = address
            .strip_prefix(&self.mail.from)
            .and_then(|s| s.strip_prefix('/'))
            .ok_or_else(scope_error)?;
        let flags = if self.mail.user.is_empty() && self.mail.password.is_empty() {
            tail
        } else {
            tail.strip_prefix(" --user ")
                .and_then(|s| s.strip_prefix(&self.mail.user))
                .and_then(|s| s.strip_prefix(':'))
                .and_then(|s| s.strip_prefix(&self.mail.password))
                .ok_or_else(scope_error)?
        };
        let (path, delete) = if let Some(s) = flags
            .strip_prefix(" --quote -\"DELE ")
            .and_then(|v| v.strip_suffix('"'))
        {
            if !path.is_empty() || !receive {
                return Err(scope_error());
            }
            (s, true)
        } else {
            (path, false)
        };
        let path = ftp::path(path)?;
        if path
            .split('/')
            .skip(1)
            .any(|v| v == "." || v.is_empty() && path != "/")
            || path.contains(['"', '#'])
        {
            return Err(scope_error());
        }
        if receive {
            let inbox = ftp::path(&self.inbox)?;
            if !under(&inbox, &path) || path.matches('/').count() > inbox.matches('/').count() + 17
            {
                return Err(scope_error());
            }
            if !delete && flags == " --list-only" {
                return Ok(Command::List(path));
            }
            if path == inbox || !path.rsplit('/').next().is_some_and(packet_name) {
                return Err(scope_error());
            }
            return if delete {
                Ok(Command::Delete(path))
            } else if flags.is_empty() {
                Ok(Command::Get(path))
            } else {
                Err(scope_error())
            };
        }
        let authorized = |folder: &str| {
            self.recipients
                .iter()
                .any(|s| ftp::path(s).is_ok_and(|p| p == folder))
        };
        match flags {
            " --list-only" if authorized(&path) => Ok(Command::List(path)),
            " --ftp-create-dirs --upload-file -" => {
                let (folder, name) = path.rsplit_once('/').ok_or_else(scope_error)?;
                let folder = ftp::path(folder)?;
                if !authorized(&folder) || !packet_name(name) {
                    return Err(scope_error());
                }
                Ok(Command::Put(folder, name.into()))
            }
            _ => Err(scope_error()),
        }
    }
}

impl State {
    pub(super) fn accept(&mut self, index: usize) {
        self.pending[index].unpacked = true;
    }
    fn channel(&mut self, cfg: &Config, receive: bool) -> Result<&mut ftp::Ftp, Fault> {
        if receive && self.lease.is_none() {
            self.lease = Some(acquire(cfg)?);
        }
        if self.ftp.is_none() {
            self.ftp = Some(cfg.connect()?);
        }
        self.ftp.as_mut().ok_or_else(scope_error)
    }
    fn list(&mut self, cfg: &Config, receive: bool, folder: &str) -> Result<Vec<u8>, Fault> {
        let entries = self.channel(cfg, receive)?.list(folder)?;
        let mut output = Vec::new();
        let mut volumes = BTreeMap::<String, BTreeMap<usize, String>>::new();
        for (name, dir) in entries {
            let full = format!("{}/{name}", folder.trim_end_matches('/'));
            if receive {
                if dir {
                    self.directories.insert(full);
                } else if !packet_name(&name) {
                    continue;
                } else if let Some((_, part)) = name.to_ascii_lowercase().rsplit_once(".7z.") {
                    let order = part.parse().map_err(|_| scope_error())?;
                    let prefix = name[..name.len() - part.len()].to_owned();
                    if volumes
                        .entry(prefix)
                        .or_default()
                        .insert(order, full)
                        .is_some()
                    {
                        return Err(scope_error());
                    }
                    continue;
                }
                output.push(name);
            } else {
                output.push(self.aliases.get(&full).cloned().unwrap_or(name));
            }
        }
        // Older archivers expose .7z.001 as a split envelope. Present a
        // contiguous set as a single readable file. Never expose gaps.
        for (prefix, parts) in volumes {
            if parts.len() > 10000 || !parts.keys().copied().eq(1..=parts.len()) {
                continue;
            }
            let name = format!("{prefix}001");
            let full = format!("{}/{name}", folder.trim_end_matches('/'));
            self.grouped.insert(full, parts.into_values().collect());
            output.push(name);
        }
        if self.directories.len() + self.grouped.len() > 10000 || output.len() > 10000 {
            return Err(scope_error());
        }
        let lines = if output.is_empty() {
            String::new()
        } else {
            output.join("\r\n") + "\r\n"
        };
        let (bytes, _, lossy) = encoding_rs::WINDOWS_1251.encode(&lines);
        if lossy {
            return Err(Fault::api(678, "FTP directory has unrepresentable names"));
        }
        Ok(bytes.into_owned())
    }
    fn get(&mut self, cfg: &Config, path: String) -> Result<Vec<u8>, Fault> {
        if self.pending.len() >= 10000 || self.pending.iter().any(|p| p.sources[0].0 == path) {
            return Err(scope_error());
        }
        let sources = self.grouped.remove(&path).unwrap_or_else(|| vec![path]);
        let mut received = Vec::with_capacity(sources.len());
        let mut data = Vec::new();
        for name in sources {
            let bytes = self.channel(cfg, true)?.get(&name)?;
            self.bytes = self.bytes.saturating_add(bytes.len());
            if bytes.is_empty()
                || data.len().saturating_add(bytes.len()) > wire::MAX_FILE
                || self.bytes > 2 * 1024 * 1024 * 1024usize
            {
                return Err(Fault::api(678, "FTP size limit exceeded"));
            }
            received.push((name, Sha256::digest(&bytes).into()));
            if data.is_empty() {
                data = bytes;
            } else {
                data.extend_from_slice(&bytes);
            }
        }
        self.pending.push(Download {
            sources: received,
            digest: Sha256::digest(&data).into(),
            requested: false,
            unpacked: false,
            linked: false,
        });
        Ok(data)
    }
    fn put(
        &mut self,
        cfg: &Config,
        folder: &str,
        remote: &str,
        transfer_id: &str,
        bytes: &[u8],
    ) -> Result<(), Fault> {
        // FTP has no portable rename-if-absent. Generate a unique final
        // name and map it back in the caller's directory listing.
        let (stem, extension) = remote.rsplit_once('.').ok_or_else(scope_error)?;
        let unique = if let Some((prefix, case)) = stem.rsplit_once('_') {
            format!("{prefix}_{transfer_id}_{case}.{extension}")
        } else {
            format!("{stem}_{transfer_id}.{extension}")
        };
        if !packet_name(&unique) {
            return Err(scope_error());
        }
        self.channel(cfg, false)?.put(folder, &unique, bytes)?;
        self.aliases.insert(
            format!("{}/{unique}", folder.trim_end_matches('/')),
            remote.to_owned(),
        );
        Ok(())
    }
}

pub(super) fn local_digest(path: &Path) -> Result<[u8; 32], Fault> {
    use std::io::Read;
    let m = path.symlink_metadata().map_err(|_| scope_error())?;
    if !m.is_file()
        || m.len() > wire::MAX_FILE as u64
        || path.canonicalize().ok().as_deref() != Some(path)
    {
        return Err(scope_error());
    }
    let mut hash = Sha256::new();
    let mut f = std::fs::File::open(path).map_err(|_| scope_error())?;
    let mut chunk = [0; 8192];
    loop {
        crate::execution::check()?;
        let n = f.read(&mut chunk).map_err(|_| scope_error())?;
        if n == 0 {
            break;
        }
        hash.update(&chunk[..n]);
    }
    Ok(hash.finalize().into())
}

pub(super) fn match_ftp_packet(access: &Access, name: &str) -> Result<Option<usize>, Fault> {
    if !access.receive
        || !access
            .network
            .config
            .as_ref()
            .is_some_and(|c| c.kind == "ftp")
    {
        return Ok(None);
    }
    let work = access.work.as_ref().ok_or_else(scope_error)?;
    let digest = local_digest(&work.join(name))?;
    let index = access
        .network
        .pending
        .iter()
        .position(|d| d.requested && !d.unpacked && d.digest == digest)
        .ok_or_else(scope_error)?;
    Ok(Some(index))
}

pub(super) fn finish(access: &mut Access) -> Result<(), Fault> {
    crate::execution::check()?;
    access.check_acknowledgements()?;
    let state = &mut access.network;
    if state.failed {
        return Err(Fault::api(678, "Exchange failed. Remote files retained"));
    }
    if let Some(mut inbox) = state.inbox.take() {
        inbox.finish()?;
    }
    if let Some(mut ftp) = state.ftp.take() {
        // Only the KS unlink of the local staging file after link restoration
        // acknowledges the import. An early DELE is a pending intent.
        for item in &state.pending {
            if !item.requested || !item.unpacked || !item.linked {
                return Err(scope_error());
            }
            for (path, hash) in &item.sources {
                crate::execution::check()?;
                if <[u8; 32]>::from(Sha256::digest(ftp.get(path)?)) != *hash {
                    return Err(Fault::api(
                        678,
                        "FTP file changed during import. Remote file retained",
                    ));
                }
            }
        }
        for item in &state.pending {
            for (path, _) in &item.sources {
                crate::execution::check()?;
                ftp.delete(path)?;
            }
        }
        ftp.quit()?;
    }
    state.lease = None;
    Ok(())
}

impl Runtime<'_> {
    // A legacy client also writes a command file but uses stream commands
    // for the transfer. Keep the temporary data in the owning session only.
    pub(in super::super) fn ftp_command_file(&self, name: &str) -> Result<bool, Fault> {
        let access = &self.exchange_access;
        if !access
            .network
            .config
            .as_ref()
            .is_some_and(|c| c.kind == "ftp")
            || !name.ends_with("commands.txt")
        {
            return Ok(false);
        }
        Ok(self.exchange_path(name, false)?.is_some_and(|path| {
            path.parent() == access.work.as_deref() && path.ends_with("commands.txt")
        }))
    }
    pub(in super::super) fn ftp_command_stream(&self, create: bool) -> Result<Value, Fault> {
        let mut slot = self.exchange_access.network.commands.borrow_mut();
        if create {
            let Value::ReadStream(s) = InputStream::value(&[]) else {
                unreachable!()
            };
            s.borrow_mut().virtual_text = true;
            *slot = Some(s);
        }
        slot.as_ref()
            .map(|s| Value::ReadStream(s.clone()))
            .ok_or_else(|| Fault::api(672, "No command stream"))
    }
    pub(in super::super) fn discard_ftp_commands(&mut self) -> bool {
        self.exchange_access
            .network
            .commands
            .get_mut()
            .take()
            .is_some()
    }
    pub(in super::super) fn ftp_staged_unlink(
        &mut self,
        path: &Path,
    ) -> Result<Option<bool>, Fault> {
        let access = &mut self.exchange_access;
        let Some(work) = &access.work else {
            return Ok(None);
        };
        if !access.receive
            || !access
                .network
                .config
                .as_ref()
                .is_some_and(|c| c.kind == "ftp")
            || !path.parent().is_some_and(|p| p == work.join("ftpswap"))
        {
            return Ok(None);
        }
        if !path.exists() {
            return Ok(Some(false));
        }
        let digest = local_digest(path)?;
        let rec = access
            .network
            .pending
            .iter_mut()
            .find(|v| v.digest == digest && v.unpacked && !v.linked)
            .ok_or_else(scope_error)?;
        std::fs::remove_file(path).map_err(|_| scope_error())?;
        rec.linked = true;
        Ok(Some(true))
    }
    pub(in super::super) fn ftp_transfer(
        &mut self,
        line: &str,
        values: &[Value],
    ) -> Result<Value, Fault> {
        let [_, Value::Null, input, output, errors, wait] = values else {
            return Err(scope_error());
        };
        if !wait.truth()
            || !matches!(output,Value::ReadStream(s) if s.borrow().virtual_text)
            || !matches!(errors,Value::ReadStream(s) if s.borrow().virtual_text)
        {
            return Err(scope_error());
        }
        let access = &self.exchange_access;
        let cfg = access
            .network
            .config
            .as_ref()
            .filter(|c| c.kind == "ftp")
            .ok_or_else(scope_error)?
            .clone();
        let operation = cfg.parse(line, access.receive)?;
        // The URI library probes each entry as a file, then as a directory.
        // A definite directory is a normal, catchable negative file probe.
        if let Command::Get(path) = &operation {
            if access.network.directories.contains(path) {
                return Err(scope_error());
            }
        }
        let result = self.run_ftp(&cfg, operation, input, output);
        if let Err(error) = result {
            let state = &mut self.exchange_access.network;
            state.ftp = None;
            state.failed = true;
            return Err(match error {
                Fault::Host(s) if !crate::execution::cancelled() => Fault::api(678, s),
                other => other,
            });
        }
        Ok(Value::integer(0))
    }
    fn run_ftp(
        &mut self,
        cfg: &Config,
        op: Command,
        input: &Value,
        output: &Value,
    ) -> Result<(), Fault> {
        let access = &mut self.exchange_access;
        let state = &mut access.network;
        let bytes = match op {
            Command::List(name) => state.list(cfg, access.receive, &name)?,
            Command::Get(name) => state.get(cfg, name)?,
            Command::Put(folder, remote) => {
                let Value::File(file) = input else {
                    return Err(scope_error());
                };
                if !file.is_open()?
                    || file.path.parent() != access.work.as_deref()
                    || !file
                        .path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(packet_name)
                    || file.path.canonicalize().ok().as_ref() != Some(&file.path)
                {
                    return Err(scope_error());
                }
                let meta = file.path.symlink_metadata().map_err(|_| scope_error())?;
                if !meta.is_file() || meta.len() > wire::MAX_FILE as u64 {
                    return Err(scope_error());
                }
                let stream = file.input(&meta)?;
                let mut s = stream.borrow_mut();
                if s.closed || s.position != 0 || s.data.len() as u64 != meta.len() {
                    return Err(scope_error());
                }
                state.put(cfg, &folder, &remote, &access.transfer_id, &s.data)?;
                s.position = s.data.len();
                s.copied_write_end = None;
                return Ok(());
            }
            Command::Delete(path) => {
                let item = state
                    .pending
                    .iter_mut()
                    .find(|d| d.sources[0].0 == path)
                    .ok_or_else(scope_error)?;
                item.requested = true;
                return Ok(());
            }
        };
        let stream = InputStream::value(&bytes);
        let copy = self.member_for_call(stream.clone(), "copyTo".into())?;
        self.call_host(
            copy,
            vec![output.clone()],
            Some(stream),
            "ftp.stdout".into(),
        )?;
        Ok(())
    }
}
