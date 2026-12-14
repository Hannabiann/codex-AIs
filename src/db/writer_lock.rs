//! DB40 exclusion lasts for one mutation. Retire the empty lock files only
//! after all writers have exited, never between two requests.
use super::{journal, snapshot};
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
    exclusive(path, false).map_err(|e| format!("DB40 volume is busy: {e}"))
}

pub(super) fn volume_lock(volume: &Path) -> Result<File, String> {
    let path = journal::sidecar(volume, ".codex-lock");
    let file = acquire(&path)?;
    // If the filesystem cannot supply a stable ID the lock is still valid,
    // but automatic removal is unsafe. Do not retain a file handle here.
    if let Ok(id) = stamp(&file) {
        USED.lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path, id);
    }
    Ok(file)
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
