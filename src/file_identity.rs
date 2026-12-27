//! Identity of an open file. A path can be replaced between two opens.
use std::{fs::File, hash::{Hash, Hasher}, path::Path};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Identity(u64, u64);

pub(crate) fn identity(file: &File) -> Result<Identity, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().map_err(|e| e.to_string())?;
        Ok(Identity(m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        #[derive(Default)]
        struct Info {
            attributes: u32,
            created: [u32; 2],
            accessed: [u32; 2],
            written: [u32; 2],
            volume: u32,
            size_high: u32,
            size_low: u32,
            links: u32,
            index_high: u32,
            index_low: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut Info) -> i32;
        }
        let mut info = Info::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Identity(
            info.volume as u64,
            (info.index_high as u64) << 32 | info.index_low as u64,
        ))
    }
}

/// A cheap path generation marker for detecting a file replaced by an
/// external maintenance process. It combines the filesystem identity with
/// size and modification time, so a same-sized KDB publication is observable.
pub(crate) fn path_signature(path: &Path) -> Result<u64, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let id = identity(&file)?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    meta.len().hash(&mut hasher);
    if let Ok(modified) = meta.modified() {
        if let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH) {
            duration.as_secs().hash(&mut hasher);
            duration.subsec_nanos().hash(&mut hasher);
        }
    }
    Ok(hasher.finish())
}

/// Cheap marker for the read path. A full identity probe is only needed when
/// this marker changes or the periodic replacement check is due.
pub(crate) fn path_metadata_signature(path: &Path) -> Result<u64, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    meta.len().hash(&mut hasher);
    if let Ok(modified) = meta.modified() {
        if let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH) {
            duration.as_secs().hash(&mut hasher);
            duration.subsec_nanos().hash(&mut hasher);
        }
    }
    Ok(hasher.finish())
}

#[cfg(windows)]
pub(crate) fn same_file(a: &File, b: &File) -> bool {
    matches!((identity(a), identity(b)), (Ok(id), Ok(other)) if id.1 != 0 && id == other)
}
