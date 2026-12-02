//! Read-only DB40 metadata. Native Volume.name: 005edc8a / 005f2ce0.
//! updatenum: 005edeb7, loaded from header +0x21 at 005f2d50.
use std::path::Path;
pub fn metadata(path: &Path, id: u32) -> Result<crate::ks::database::Volume, String> {
    let header = super::mainkey::MainKey::open(path)?.read(0, 0x121)?;
    if &header[..4] != b"DB40" {
        return Err("unsupported volume metadata format".into());
    }
    let title = &header[0xa1..];
    let end = title
        .iter()
        .position(|b| *b == 0)
        .ok_or("unterminated volume title")?;
    let name = path.to_string_lossy().into_owned();
    let name = if cfg!(windows) {
        if let Some(rest) = name.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else {
            name.strip_prefix(r"\\?\").unwrap_or(&name).to_string()
        }
    } else {
        name
    };
    Ok(crate::ks::database::Volume {
        id,
        name,
        title: super::decode(&title[..end]),
        update: u16::from_le_bytes(header[0x21..0x23].try_into().unwrap()),
        lease: None,
    })
}
