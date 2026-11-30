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

#[cfg(test)]
fn extend(start: u64, end: u64, useful: u64, next: u64, len: usize) -> Option<(u64, u64)> {
    extend_with(start, end, useful, next, len, false)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn fixture() -> (Vec<u8>, Vec<Entry>) {
        let mut image = vec![0; 140_000];
        image[..4].copy_from_slice(b"DB40");
        image[5..7].copy_from_slice(&0x614u16.to_le_bytes());
        image[19..21].copy_from_slice(&128u16.to_le_bytes());
        image[21..23].copy_from_slice(&1u16.to_le_bytes());
        image[417..421].copy_from_slice(&10u32.to_le_bytes());
        image[421] = b'K';
        image[430..432].copy_from_slice(&0xffffu16.to_le_bytes());
        let mut tree = MainKey::from_image(Arc::new(image.clone())).unwrap();
        let mut entries = Vec::new();
        // Dense and sparse records, a long scalar requiring continuation,
        // a prefix ending at an allocation map, and a short prefix at EOF.
        for (i, block) in [2, 8, 48, 100, 1022, 1030, 1088].into_iter().enumerate() {
            let oid = 100 - i as u32;
            let value = vec![b'a' + i as u8; if i == 3 { 3000 } else { i * 3 }];
            let mut payload = Vec::new();
            for n in [7u16, 2, 2, 5, 1024] {
                payload.extend(n.to_le_bytes());
            }
            payload.extend(oid.to_le_bytes());
            for n in [2u16, 27, value.len() as u16] {
                payload.extend(n.to_le_bytes());
            }
            payload.extend(value);
            let at = tree.offset(block) as usize;
            image[at..at + 4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            image[at + 4] = b'C';
            image[at + 5..at + 7].copy_from_slice(&123u16.to_le_bytes());
            image[at + 7..at + 7 + payload.len()].copy_from_slice(&payload);
            entries.push(Entry {
                oid,
                block,
                checksum: 123,
            });
        }
        entries.push(Entry {
            oid: 5,
            block: u32::MAX,
            checksum: 0,
        });
        // Shrink the final prefix without truncating its actual record.
        image.truncate(tree.offset(1088) as usize + 80);
        tree.reads = 0;
        (image, entries)
    }

    #[test]
    fn coalesced_values_match_full_records_at_maps_eof_and_long_scalars() {
        let (image, mut entries) = fixture();
        let mut plain = MainKey::from_image(Arc::new(image.clone())).unwrap();
        let mut expected = std::collections::BTreeMap::new();
        for &e in &entries[..entries.len() - 1] {
            let r = plain.record(e).unwrap();
            expected.insert(e.oid, r.string(27).unwrap().to_vec());
        }
        let mut tree = MainKey::from_image(Arc::new(image)).unwrap();
        entries.reverse();
        let mut actual = std::collections::BTreeMap::new();
        assert!(tree
            .scan_scalar_prefixes(&mut entries, |t, e, p| {
                let text = t.record_text_values(e, 27, Some(p))?;
                let attrs = t.record_attributes_from_prefix(e, Some(p))?.0;
                let links = t.record_links_from_prefix(e, p)?;
                assert_eq!(links, t.record_links(e)?);
                assert_eq!(links.0, attrs.area);
                assert_eq!(attrs.string(27), Some(text.values[0].as_slice()));
                actual.insert(e.oid, text.values[0].clone());
                Ok(true)
            })
            .unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn coalescing_bounds_gaps_and_overlap_without_counting_duplicate_bytes() {
        assert_eq!(extend(0, 2055, 2055, 0, 2055), Some((2055, 2055)));
        assert_eq!(extend(0, 2055, 2055, 1024, 2055), Some((3079, 3079)));
        assert!(extend(0, 2055, 2055, 7000, 2055).is_none());
        assert!(extend(0, 2055, 2055, 6000, 1).is_none());
        assert!(extend(0, 65535, 65535, 65535, 2).is_none());
        let mut end = 2055;
        let mut useful = end;
        for next in (128..100_000).step_by(128) {
            let Some((e, u)) = extend(0, end, useful, next, 2055) else {
                break;
            };
            assert!(e <= MAX_READ && e <= 2 * u);
            end = e;
            useful = u;
        }
    }

    #[test]
    fn bulk_link_scan_preserves_values_and_bounds_read_amplification() {
        let (image, entries) = fixture();
        let run = |bulk| {
            let mut tree = MainKey::from_image(Arc::new(image.clone())).unwrap();
            let mut entries = entries.clone();
            let mut values = Vec::new();
            tree.scan_prefixes(&mut entries, bulk, |t, e, p| {
                values.push((e.oid, t.record_attributes_from_prefix(e, Some(p))?.0));
                Ok(true)
            })
            .unwrap();
            values
        };
        assert_eq!(run(false), run(true));
        assert!(extend_with(0, 2055, 2055, 60000, 2055, false).is_none());
        assert_eq!(
            extend_with(0, 2055, 2055, 60000, 2055, true),
            Some((62055, 4110))
        );
        // Large gaps, excessive sparse data and overlapping prefixes remain bounded.
        assert!(extend_with(0, 2055, 2055, 68000, 2055, true).is_none());
        assert!(extend_with(0, 1, 1, 32000, 1, true).is_none());
        assert!(extend_with(0, 1048576, 1048576, 1048576, 1, true).is_none());
        assert_eq!(
            extend_with(0, 2055, 2055, 0, 2055, true),
            Some((2055, 2055))
        );
    }

    #[test]
    fn coalescing_preserves_header_oid_errors_and_early_stop() {
        let (image, mut entries) = fixture();
        let mut tree = MainKey::from_image(Arc::new(image.clone())).unwrap();
        let mut count = 0;
        assert!(!tree
            .scan_scalar_prefixes(&mut entries, |_, _, _| {
                count += 1;
                Ok(false)
            })
            .unwrap());
        assert_eq!(count, 1);
        for corrupt_oid in [false, true] {
            let mut tree = MainKey::from_image(Arc::new(image.clone())).unwrap();
            let mut entry = entries[0];
            if corrupt_oid {
                entry.oid += 1;
            } else {
                entry.checksum += 1;
            }
            let error = tree
                .scan_scalar_prefixes(&mut [entry], |t, e, p| {
                    t.record_text_values(e, 27, Some(p))?;
                    Ok(true)
                })
                .unwrap_err();
            assert!(
                error.contains(if corrupt_oid {
                    "OID changed"
                } else {
                    "header mismatch"
                }),
                "{error}"
            );
        }
    }

    #[test]
    fn positioned_reads_and_scan_keep_frozen_snapshot_after_disk_changes() {
        use std::io::{Seek, SeekFrom, Write};
        let (image, mut entries) = fixture();
        let path = std::env::temp_dir().join(format!(
            "codex-scalar-{}-{}.db4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&image).unwrap();
        let mut head = [0; 4];
        read_exact_at(&mut file, &mut head, 0).unwrap();
        assert_eq!(&head, b"DB40");
        assert_eq!(
            read_exact_at(&mut file, &mut head, image.len() as u64 - 2)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::UnexpectedEof
        );
        let mut tree = MainKey::open(&path).unwrap();
        let mut count = 0;
        tree.scan_scalar_prefixes(&mut entries, |t, e, p| {
            if count == 0 {
                // Model the writer freezing a snapshot before publishing a
                // changed file. Later groups and long-prefix retries must
                // continue to see that same old generation.
                t.snapshot.bytes.set(Arc::new(image.clone())).unwrap();
                file.seek(SeekFrom::Start(0)).unwrap();
                file.write_all(&vec![0; image.len()]).unwrap();
            }
            let value = t.record_text_values(e, 27, Some(p))?;
            let index = (100 - e.oid) as usize;
            assert_eq!(
                value.values,
                vec![vec![
                    b'a' + index as u8;
                    if index == 3 { 3000 } else { index * 3 }
                ]]
            );
            count += 1;
            Ok(true)
        })
        .unwrap();
        assert_eq!(count, 7);
        drop(tree);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }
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
