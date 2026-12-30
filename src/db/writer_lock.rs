//! DB40 exclusion lasts for one mutation. Retire the empty lock files only
//! after all writers have exited, never between two requests.
use super::{journal, snapshot};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

type Stamp = (snapshot::Identity, SystemTime);
static USED: Mutex<BTreeMap<PathBuf, Stamp>> = Mutex::new(BTreeMap::new());

fn stamp(file: &File) -> io::Result<Stamp> {
    let identity = snapshot::identity(file).map_err(io::Error::other)?;
    Ok((identity, file.metadata()?.modified()?))
}

fn exclusive(path: &Path, cleanup: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(!cleanup);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if cleanup {
            const GENERIC_READ: u32 = 0x8000_0000;
            const DELETE: u32 = 0x0001_0000;
            options.access_mode(GENERIC_READ | DELETE);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular lock file"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("reparse point in lock path"));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // A concurrent shutdown could unlink the name between open and
        // flock. Never publish under a lock on an obsolete inode.
        let current = std::fs::symlink_metadata(path)?;
        if meta.nlink() != 1 || (meta.dev(), meta.ino()) != (current.dev(), current.ino()) {
            return Err(io::Error::other("lock path changed or has multiple links"));
        }
    }
    Ok(file)
}

fn acquire(path: &Path) -> Result<File, String> {
    exclusive(path, false).map_err(|e| {
        format!("DB40 volume is busy: path={} error={e}", path.display())
    })
}

pub(super) fn volume_lock(volume: &Path) -> Result<File, String> {
    let legacy_path = journal::sidecar(volume, ".codex-lock");
    // Some older installations left an empty `.codex-lock` with an ACL that
    // permits reading but denies the account the write/delete access needed
    // for an exclusive DB40 lease.  Do not change that file's ACL in place.
    // First probe it read-only with no sharing.  If another process owns the
    // legacy lease, the probe fails with a sharing violation and the volume
    // remains busy.  If it is merely an inaccessible stale sidecar, use a
    // fresh lease name owned by this installation.
    let (path, file) = match acquire(&legacy_path) {
        Ok(file) => (legacy_path, file),
        Err(error)
            if legacy_sidecar_is_inaccessible(&legacy_path)
                || (is_access_denied(&error) && !legacy_path.exists()) =>
        {
            let path = fallback_lock_path(volume)?;
            let file = acquire(&path).map_err(|fallback| {
                format!("{error}; fallback DB40 lease failed: {fallback}")
            })?;
            (path, file)
        }
        Err(error) => return Err(error),
    };
    // If the filesystem cannot supply a stable ID the lock is still valid,
    // but automatic removal is unsafe. Do not retain a file handle here.
    if let Ok(id) = stamp(&file) {
        USED.lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path, id);
    }
    Ok(file)
}

fn is_access_denied(error: &str) -> bool {
    error.contains("os error 5")
        || error.contains("Access is denied")
        || error.contains("Отказано в доступе")
}

fn fallback_lock_path(volume: &Path) -> Result<PathBuf, String> {
    let canonical = volume
        .canonicalize()
        .unwrap_or_else(|_| volume.to_path_buf());
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    let name = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let mut candidates = Vec::new();
    if let Some(value) = std::env::var_os("KODEKS_LOCK_DIR") {
        candidates.push(PathBuf::from(value));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join(".codex-locks"));
        }
    }
    candidates.push(std::env::temp_dir().join("codex-AIs").join("DB40-locks"));
    let mut errors = Vec::new();
    for directory in candidates {
        match std::fs::create_dir_all(&directory) {
            Ok(()) => return Ok(directory.join(format!("{name}.codex-lock"))),
            Err(error) => errors.push(format!("{}: {error}", directory.display())),
        }
    }
    Err(format!("cannot create fallback DB40 lock directory: {}", errors.join("; ")))
}

#[cfg(windows)]
fn legacy_sidecar_is_inaccessible(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() != 0 {
        return false;
    }
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .share_mode(0)
        .custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    // Read access is enough to distinguish an ACL problem from a live lease.
    // A live old writer keeps the file open without sharing and therefore
    // makes this probe fail with a sharing violation.
    options.open(path).is_ok()
}

#[cfg(not(windows))]
fn legacy_sidecar_is_inaccessible(_path: &Path) -> bool {
    false
}

/// Lease files are owned by the transaction directory and its recovery code.
pub(super) fn transaction_lease(directory: &Path) -> Result<File, String> {
    acquire(&directory.join("lease.codex-lock"))
}

#[cfg(windows)]
fn unlink_locked(file: &File, _path: &Path) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileInformationByHandle(
            handle: *mut c_void,
            class: i32,
            info: *mut c_void,
            size: u32,
        ) -> i32;
    }
    // FILE_DISPOSITION_INFO contains one BOOLEAN. Delete the verified file
    // by handle while sharing is still denied, without a close/reopen race.
    const FILE_DISPOSITION_INFO: i32 = 4;
    let mut delete: u8 = 1;
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FILE_DISPOSITION_INFO,
            std::ptr::addr_of_mut!(delete).cast(),
            1,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn unlink_locked(_file: &File, path: &Path) -> io::Result<()> {
    // All participating writers verify the inode after acquiring flock.
    // Keep that lock held until the directory entry has been removed.
    std::fs::remove_file(path)
}

fn retire(path: &Path, expected: Stamp) -> io::Result<()> {
    let file = exclusive(path, true)?;
    if file.metadata()?.len() == 0 && stamp(&file)? == expected {
        unlink_locked(&file, path)?;
    }
    Ok(())
}

pub(crate) fn cleanup_volume_locks() {
    let paths = std::mem::take(&mut *USED.lock().unwrap_or_else(|e| e.into_inner()));
    for (path, expected) in paths {
        if let Err(e) = retire(&path, expected) {
            if e.kind() != io::ErrorKind::NotFound {
                let _ = writeln!(io::stderr(), "Leaving DB40 lock {}: {e}", path.display());
            }
        }
    }
}

/// Result of inspecting sidecar lock files left by an interrupted process.
#[derive(Debug, Default)]
pub(crate) struct LockCleanup {
    pub removed: usize,
    pub candidates: Vec<PathBuf>,
}

/// Remove empty orphaned volume locks while holding the same exclusive lock
/// used by DB40 writers. A busy, non-empty, redirected, or transaction lease
/// file is retained for recovery or inspection.
pub(crate) fn cleanup_orphan_locks(root: &Path) -> Result<usize, String> {
    cleanup_orphan_locks_detailed(root, false).map(|result| result.removed)
}

/// Inspect or remove orphaned lock sidecars. Dry-run mode only lists files
/// that could be removed and never unlinks them.
pub(crate) fn cleanup_orphan_locks_detailed(
    root: &Path,
    dry_run: bool,
) -> Result<LockCleanup, String> {
    let metadata = std::fs::symlink_metadata(root).map_err(|e| e.to_string())?;
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return Err("DB40 recovery root must be a regular directory".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut pending = vec![root];
    let mut result = LockCleanup::default();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.to_string()),
            };
            if kind.is_symlink() || is_reparse_point(&metadata) {
                continue;
            }
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            if !kind.is_file()
                || !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(is_codex_lock_name)
                || is_transaction_lease(&path)
            {
                continue;
            }
            match retire_orphan(&path, dry_run) {
                Ok(true) if dry_run => result.candidates.push(path),
                Ok(true) => result.removed += 1,
                Ok(false) => {}
                Err(error) if is_expected_lock_race(&error) => {}
                Err(error) => {
                    let _ = writeln!(
                        io::stderr(),
                        "Leaving DB40 lock {}: {error}",
                        path.display()
                    );
                }
            }
        }
    }
    Ok(result)
}

fn is_codex_lock_name(name: &str) -> bool {
    name.ends_with(".codex-lock") || name.ends_with(".codex-lock-v2")
}

fn is_transaction_lease(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if name != "lease.codex-lock" {
        return false;
    }
    let Some(transaction_dir) = path.parent() else {
        return false;
    };
    let Some(transaction_name) = transaction_dir.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !(transaction_name.starts_with("tx-") || transaction_name.starts_with("done-")) {
        return false;
    }
    transaction_dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "codex-AIs.transactions")
}

fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn is_expected_lock_race(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::AlreadyExists
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        matches!(error.raw_os_error(), Some(5 | 32 | 33))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn retire_orphan(path: &Path, dry_run: bool) -> io::Result<bool> {
    let file = exclusive(path, true)?;
    if file.metadata()?.len() != 0 {
        return Ok(false);
    }
    if !dry_run {
        unlink_locked(&file, path)?;
    }
    Ok(true)
}
