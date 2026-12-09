//! Scoped file replacement for stored KS settings forms. The host grants one
//! path, while the script controls its contents through ordinary File APIs.
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    path::{Component, Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

struct State {
    path: PathBuf,
    temporary: PathBuf,
    original: Option<Vec<u8>>,
    writable: bool,
    changed: bool,
}
thread_local! { static ACTIVE: RefCell<Option<State>> = const { RefCell::new(None) }; }
static LOCK: Mutex<()> = Mutex::new(());
pub(crate) struct Guard {
    _lock: MutexGuard<'static, ()>,
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn regular(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
            Err("Settings file must be a regular file".into())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
impl Guard {
    pub(crate) fn begin(path: &Path, writable: bool) -> Result<Self, String> {
        if ACTIVE.with(|s| s.borrow().is_some()) {
            return Err("Nested settings file scope".into());
        }
        let lock = loop {
            crate::execution::check()?;
            match LOCK.try_lock() {
                Ok(lock) => break lock,
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err("Settings file lock poisoned".into())
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
            }
        };
        let parent = path
            .parent()
            .ok_or("Settings path has no parent")?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let path = parent.join(path.file_name().ok_or("Settings path has no name")?);
        regular(&path)?;
        let original = read(&path)?;
        let temporary = parent.join(format!(
            ".codex-settings-{}.part",
            crate::settings::nonce().map_err(|e| e.to_string())?
        ));
        ACTIVE.with(|s| {
            *s.borrow_mut() = Some(State {
                path,
                temporary,
                original,
                writable,
                changed: false,
            })
        });
        Ok(Self { _lock: lock })
    }
    pub(crate) fn version(&self) -> String {
        ACTIVE.with(|s| {
            let s = s.borrow();
            let s = s.as_ref().unwrap();
            let mut hash = Sha256::new();
            hash.update([u8::from(s.original.is_some())]);
            if let Some(bytes) = &s.original {
                hash.update(bytes);
            }
            format!("{:x}", hash.finalize())
        })
    }
    pub(crate) fn commit(&self) -> Result<(), String> {
        ACTIVE.with(|s| {
            let mut s = s.borrow_mut();
            let s = s.as_mut().unwrap();
            if !s.changed {
                return Ok(());
            }
            crate::execution::check()?;
            regular(&s.path)?;
            if read(&s.path)? != s.original {
                return Err("Settings file changed outside this request".into());
            }
            let next = std::fs::read(&s.temporary).map_err(|e| e.to_string())?;
            if let Some(previous) = &s.original {
                let backup = s.path.with_file_name(format!(
                    "{}.bak",
                    s.path.file_name().unwrap().to_string_lossy()
                ));
                regular(&backup)?;
                crate::settings::atomic_write(&backup, previous).map_err(|e| e.to_string())?;
            }
            crate::settings::atomic_write(&s.path, &next).map_err(|e| e.to_string())?;
            s.original = Some(next);
            s.changed = false;
            Ok(())
        })
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        ACTIVE.with(|s| {
            if let Some(s) = s.borrow_mut().take() {
                let _ = std::fs::remove_file(s.temporary);
            }
        });
    }
}

pub(super) fn resolve(
    root: &Path,
    name: &str,
    create: bool,
) -> Result<Option<(PathBuf, bool)>, String> {
    ACTIVE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(s) = s.as_mut() else {
            return Ok(None);
        };
        let requested = root.join(super::super::path::script_path(name));
        if requested
            .components()
            .any(|p| matches!(p, Component::ParentDir))
        {
            return Ok(None);
        }
        let Some(parent) = requested.parent() else {
            return Ok(None);
        };
        let Ok(parent) = parent.canonicalize() else {
            return Ok(None);
        };
        let Some(leaf) = requested.file_name() else {
            return Ok(None);
        };
        let requested = parent.join(leaf);
        let equal = if cfg!(windows) {
            requested
                .to_string_lossy()
                .eq_ignore_ascii_case(&s.path.to_string_lossy())
        } else {
            requested == s.path
        };
        if !equal {
            return Ok(None);
        }
        regular(&s.path)?;
        if create && !s.writable {
            return Err("Settings file writes require a validated POST".into());
        }
        if s.writable && !s.changed && (create || s.original.is_some()) {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&s.temporary)
                .map_err(|e| e.to_string())?;
            // File(name) opens an existing authorized stream for read/write.
            // Copy first; opening it must not truncate the original contents.
            if !create {
                if let Some(bytes) = &s.original {
                    file.write_all(bytes).map_err(|e| e.to_string())?;
                }
            }
            s.changed = true;
        }
        Ok(Some((
            if s.changed {
                s.temporary.clone()
            } else {
                s.path.clone()
            },
            s.writable,
        )))
    })
}
