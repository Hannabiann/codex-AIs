//! Bounded coalescing for a known set of scalar prefixes. Sparse scans must
//! not fetch a full cache page for every record (large document bodies follow).
use super::{Entry, MainKey};

const MAX_READ: u64 = 64 * 1024;
const MAX_GAP: u64 = 4096;

// Pass the offset with the read instead of issuing a separate seek syscall.
// Windows' stable seek_read may return a short read; preserve read_exact's
// Interrupted/EOF behavior. The reader owns this handle and serializes access.
pub(super) fn read_exact_at(
    file: &mut std::fs::File,
    mut bytes: &mut [u8],
    mut offset: u64,
) -> std::io::Result<()> {
    while !bytes.is_empty() {
        #[cfg(windows)]
        let result = std::os::windows::fs::FileExt::seek_read(file, bytes, offset);
        #[cfg(unix)]
        let result = std::os::unix::fs::FileExt::read_at(file, bytes, offset);
        #[cfg(not(any(windows, unix)))]
        let result = {
            use std::io::{Read, Seek, SeekFrom};
            file.seek(SeekFrom::Start(offset))?;
            file.read(bytes)
        };
        match result {
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                offset += n as u64;
                bytes = &mut bytes[n..];
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}


fn extend_with(
    start: u64,
    end: u64,
    useful: u64,
    next: u64,
    len: usize,
    bulk: bool,
) -> Option<(u64, u64)> {
    let (max_read, max_gap, density) = if bulk {
        (1024 * 1024, 64 * 1024, 32)
    } else {
        (MAX_READ, MAX_GAP, 2)
    };
    if next < start || next.saturating_sub(end) > max_gap {
        return None;
    }
    let next_end = next.checked_add(len as u64)?;
    // Count only new useful bytes, not overlap: duplicates must not make a
    // sparse group appear dense enough to prefetch large intervening bodies.
    let useful = useful + next_end.saturating_sub(next.max(end));
    let end = end.max(next_end);
    if end - start > max_read || end - start > useful.saturating_mul(density) {
        return None;
    }
    Some((end, useful))
}



impl MainKey {
    pub(super) fn scalar_prefix_len(&self, offset: u64) -> Result<usize, String> {
        let span = (self.unit * 8 + 1) * self.unit * self.map_units;
        let until_map = span - (offset - 289) % span;
        let available = self
            .size
            .checked_sub(offset)
            .ok_or("record outside volume")?;
        Ok(available.min(until_map).min(2055) as usize)
    }

    pub(in crate::db) fn scan_scalar_prefixes(
        &mut self,
        entries: &mut [Entry],
        visit: impl FnMut(&mut Self, Entry, &[u8]) -> Result<bool, String>,
    ) -> Result<bool, String> {
        self.scan_prefixes(entries, false, visit)
    }
    /// A complete reverse-link sweep amortizes per-read latency. Sparse SQL
    /// filters retain the conservative 64 KiB policy above.
    pub(in crate::db) fn scan_link_prefixes(
        &mut self,
        entries: &mut [Entry],
        visit: impl FnMut(&mut Self, Entry, &[u8]) -> Result<bool, String>,
    ) -> Result<bool, String> {
        self.scan_prefixes(entries, entries.len() >= 16384, visit)
    }
    fn scan_prefixes(
        &mut self,
        entries: &mut [Entry],
        bulk: bool,
        mut visit: impl FnMut(&mut Self, Entry, &[u8]) -> Result<bool, String>,
    ) -> Result<bool, String> {
        entries.sort_unstable_by_key(|entry| (entry.block, entry.oid));
        let mut cursor = 0;
        while cursor < entries.len() && entries[cursor].block != u32::MAX {
            crate::execution::check()?;
            let start = self.offset(entries[cursor].block);
            let length = self.scalar_prefix_len(start)?;
            let mut end = start + length as u64;
            let mut useful = length as u64;
            let mut stop = cursor + 1;
            while stop < entries.len() && entries[stop].block != u32::MAX {
                let next = self.offset(entries[stop].block);
                let len = self.scalar_prefix_len(next)?;
                let Some((new_end, new_useful)) = extend_with(start, end, useful, next, len, bulk)
                else {
                    break;
                };
                end = new_end;
                useful = new_useful;
                stop += 1;
            }
            // read() uses the same pinned snapshot and publication guard as
            // individual reads. The buffer is local; writes cannot reuse it.
            let bytes = self.read(start, (end - start) as usize)?;
            for &entry in &entries[cursor..stop] {
                crate::execution::check()?;
                let at = self.offset(entry.block);
                let len = self.scalar_prefix_len(at)?;
                let offset = (at - start) as usize;
                if !visit(self, entry, &bytes[offset..offset + len])? {
                    return Ok(false);
                }
            }
            cursor = stop;
        }
        Ok(true)
    }
}
