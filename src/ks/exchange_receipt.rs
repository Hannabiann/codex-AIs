//! Scope file delivery to the current transfer. Files in an input folder
//! remain owned by the sender until KS has backed up, unpacked and imported
//! that exact packet and then requests Unlink after restoring its links.
use super::*;
use std::ffi::OsStr;

#[derive(Default)]
pub(super) struct Receipts {
    pub(super) inbox: Option<PathBuf>,
    pending: Vec<Backup>,
    accepted: Vec<Backup>,
    generation: usize,
}

struct Backup {
    path: PathBuf,
    digest: [u8; 32],
}

fn denied() -> Fault {
    Fault::api(678, "Exchange packet or backup changed. Source retained")
}

pub(in super::super) fn component(value: &OsStr) -> bool {
    let Some(s) = value.to_str() else {
        return false;
    };
    if s.is_empty()
        || s.ends_with([' ', '.'])
        || s.contains([':', '/', '\\', '\0', '*', '?', '"', '<', '>', '|'])
        || s.chars().any(char::is_control)
    {
        return false;
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_lowercase();
    !matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) && !["com", "lpt"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
    })
}

impl Access {
    // The original path is minute-granular. Different POP groups and FTP
    // directories can have an identical basename. Keep split volumes together
    // but give each accepted network packet its own backup directory.
    pub(super) fn transfer_relative(&self, root: &Path, rel: &Path) -> Result<PathBuf, Fault> {
        if self.backup.as_deref() != Some(root) || rel.as_os_str().is_empty() {
            return Ok(rel.to_owned());
        }
        let mut parts = rel.components();
        let Some(Component::Normal(folder)) = parts.next() else {
            return Err(denied());
        };
        if !component(folder) || parts.as_path().components().count() > 1 {
            return Err(denied());
        }
        if self.network.config.is_none() {
            return Ok(rel.to_owned());
        }
        let private = format!("exchange-{}-{}", self.transfer_id, self.receipts.generation);
        // Re-validating a File handle must be idempotent. Do not resolve
        // stale handles into a different generation.
        if folder.to_string_lossy().starts_with("exchange-") && folder != OsStr::new(&private) {
            return Err(denied());
        }
        Ok(PathBuf::from(private).join(parts.as_path()))
    }

    pub(super) fn validate_transfer_path(&self, root: &Path, path: &Path) -> Result<(), Fault> {
        if root == path || self.work.as_deref() == Some(root) {
            return Ok(());
        }
        if self.backup.as_deref() == Some(root) {
            if path.parent() == Some(root) {
                return if path.is_file() {
                    Err(denied())
                } else {
                    Ok(())
                };
            }
            if !self.backup_target(path) {
                return Err(denied());
            }
        } else if path.parent() != Some(root) {
            return Err(denied());
        }
        if !path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(packet_name)
            || path.is_dir()
        {
            return Err(denied());
        }
        Ok(())
    }

    pub(super) fn backup_target(&self, target: &Path) -> bool {
        self.receive
            && self
                .backup
                .as_deref()
                .is_some_and(|backup| target.parent().and_then(Path::parent) == Some(backup))
    }

    pub(super) fn note_backup(&mut self, source: &Path, target: PathBuf) -> Result<(), Fault> {
        let digest = network::local_digest(&target)?;
        if digest != network::local_digest(source)? {
            return Err(denied());
        }
        self.receipts.pending.push(Backup {
            path: target,
            digest,
        });
        Ok(())
    }

    pub(super) fn verify_backups(&self, first: &str) -> Result<(), Fault> {
        if !self.receive {
            return Err(denied());
        }
        let work = self.work.as_deref().ok_or_else(denied)?;
        let parts = &self.receipts.pending;
        let split = first.to_ascii_lowercase().ends_with(".7z.001");
        if parts.is_empty() || (!split && parts.len() != 1) {
            return Err(denied());
        }
        let mut seen = std::collections::HashSet::new();
        for part in parts {
            let leaf = part
                .path
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or_else(denied)?;
            if split {
                let (base, num) = leaf.rsplit_once('.').ok_or_else(denied)?;
                let n = num.parse::<usize>().map_err(|_| denied())?;
                if !base.eq_ignore_ascii_case(&first[..first.len() - 4])
                    || n == 0
                    || n > parts.len()
                    || !seen.insert(n)
                {
                    return Err(denied());
                }
            } else if !leaf.eq_ignore_ascii_case(first) {
                return Err(denied());
            }
            if network::local_digest(&work.join(leaf))? != part.digest
                || network::local_digest(&part.path)? != part.digest
            {
                return Err(denied());
            }
        }
        Ok(())
    }

    pub(super) fn accept_backups(&mut self) {
        let receipts = &mut self.receipts;
        receipts.accepted.append(&mut receipts.pending);
        receipts.generation += 1;
    }

    pub(super) fn check_acknowledgements(&self) -> Result<(), Fault> {
        // A changed or lost backup must block the remote commit, even if the
        // KS caller released the workspace through a finally clause.
        if self.network.config.is_some() {
            if !self.receipts.pending.is_empty() {
                return Err(denied());
            }
            for backup in &self.receipts.accepted {
                if network::local_digest(&backup.path)? != backup.digest {
                    return Err(denied());
                }
            }
        }
        Ok(())
    }
}

impl Runtime<'_> {
    pub(in super::super) fn exchange_publication(&self, path: &Path) -> Result<bool, Fault> {
        if self.exchange_work_file(path) {
            return Ok(false);
        }
        if self.exchange_access.backup_target(path)
            || self.is_exchange_destination(path)
                && path
                    .file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(packet_name)
        {
            return Ok(true);
        }
        Err(denied())
    }

    pub(in super::super) fn protected_exchange_operation(
        &mut self,
        op: &str,
        path: &Path,
    ) -> Result<Option<bool>, Fault> {
        if self.exchange_work_file(path) {
            return Ok(None);
        }
        let access = &mut self.exchange_access;
        if let Some(root) = access.backup.as_deref().filter(|p| path.starts_with(p)) {
            if op == "MkDir" && path.parent() == Some(root) {
                return Ok(Some(std::fs::create_dir(path).is_ok()));
            }
            return Ok(Some(false));
        }
        if op == "Unlink"
            && path
                .parent()
                .is_some_and(|p| Some(p) == access.receipts.inbox.as_deref())
        {
            let items = &mut access.receipts.accepted;
            let index = items
                .iter()
                .position(|r| r.path.file_name() == path.file_name())
                .ok_or_else(denied)?;
            let receipt = &items[index];
            if network::local_digest(&receipt.path)? != receipt.digest
                || network::local_digest(path)? != receipt.digest
            {
                return Err(denied());
            }
            crate::execution::check()?;
            std::fs::remove_file(path).map_err(|_| denied())?;
            items.swap_remove(index);
            return Ok(Some(true));
        }
        // Never remove a configured directory or overwrite a packet that
        // another server delivered before our CREATE_ALWAYS call.
        Ok(Some(false))
    }
}
