//! Identity of an open file. A path can be replaced between two opens.
use std::fs::File;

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

#[cfg(windows)]
pub(crate) fn same_file(a: &File, b: &File) -> bool {
    matches!((identity(a), identity(b)), (Ok(id), Ok(other)) if id.1 != 0 && id == other)
}
