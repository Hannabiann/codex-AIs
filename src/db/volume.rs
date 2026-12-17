//! Read-only DB40 metadata. Includes the volume name.
//! Updatenum is loaded from header +0x21.
use std::path::Path;
use crate::ks::database::{Volume, VolumeStats};
use super::mainkey::MainKey;

fn stats(path: &Path, index: &MainKey, header: &[u8], epoch: u64, signed: bool) -> Result<VolumeStats, String> {
    Ok(VolumeStats {
        epoch,
        version: index.version(),
        format: u16::from_le_bytes(header[5..7].try_into().unwrap()),
        maxdoc: u32::from_le_bytes(header[7..11].try_into().unwrap()),
        size: index.snapshot_size(),
        demo: header[0x23] != 0,
        has_words: index.has_field_index(u16::MAX, 2),
        file_read_only: std::fs::metadata(path).map_err(|e| e.to_string())?.permissions().readonly(),
        signed,
    })
}

fn epoch() -> u64 {
    super::writer::report::epoch().unwrap_or_else(super::writer::epoch)
}

/// A report must observe counters from its own DB40 image, even after a
/// concurrent commit. The mount's original counters suffice until a write.
pub(super) fn current(v: &Volume) -> Result<VolumeStats, String> {
    let now = epoch();
    if now == v.stats.epoch && !super::writer::report::active() {return Ok(v.stats);}
    let path = Path::new(&v.name);
    let mut index = MainKey::open(path)?;
    let header = index.read(0,0x121)?;
    stats(path,&index,&header,now,v.stats.signed)
}

pub fn metadata(path: &Path, id: u32, serial: u32, signed: bool) -> Result<Volume, String> {
    let now = epoch();
    let mut index = MainKey::open(path)?;
    let header = index.read(0, 0x121)?;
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
    Ok(Volume {
        id,
        serial,
        open_for_update: false,
        instance: std::sync::Arc::new(()),
        stats: stats(path, &index, &header, now, signed)? ,
        name,
        title: super::decode(&title[..end]),
        update: u16::from_le_bytes(header[0x21..0x23].try_into().unwrap()),
        lease: None,
    })
}
