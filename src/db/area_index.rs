//! DB40 0x614 compressed links: field indexes and K(0xffff,1) area membership.
//! No name-field or file-scan fallback.
use super::{u16at, u32at, MainKey};
use std::collections::HashSet;

type Key = (u32, u32); // key, first OID of a compressed segment
struct Segment<'a> {
    key: Key,
    bytes: &'a [u8],
    left: Option<u32>,
}
struct Node<'a> {
    segments: Vec<Segment<'a>>,
    right: Option<u32>,
}

fn node(
    bytes: &[u8],
    lower: Option<Key>,
    upper: Option<Key>,
    index: (u16, u16),
) -> Result<Node<'_>, String> {
    if bytes.len() < 7 || u16at(bytes, 0) != index.1 || u16at(bytes, 2) != index.0 {
        return Err("not a compressed link index node".into());
    }
    let count = u16at(bytes, 4) as usize;
    let branch = bytes[6] != 0;
    let base = 7 + count * 2;
    if base > bytes.len() {
        return Err("truncated compressed link index offset table".into());
    }
    let mut segments = Vec::with_capacity(count);
    let mut previous = 0;
    let mut previous_key = lower;
    for i in 0..count {
        let end = u16at(bytes, 7 + i * 2) as usize;
        let start = previous + if branch { 4 } else { 0 };
        if end < start + 9 || base + end > bytes.len() {
            return Err("invalid compressed link index entry bounds".into());
        }
        let key = (u32at(bytes, base + start), u32at(bytes, base + start + 4));
        if previous_key.is_some_and(|p| p >= key) || upper.is_some_and(|p| key >= p) {
            return Err("unordered compressed link index keys/subtrees".into());
        }
        let left = if branch {
            Some(child(bytes, base + previous)?)
        } else {
            None
        };
        segments.push(Segment {
            key,
            bytes: &bytes[base + start..base + end],
            left,
        });
        previous = end;
        previous_key = Some(key);
    }
    let right = if branch {
        Some(child(bytes, base + previous)?)
    } else {
        None
    };
    Ok(Node { segments, right })
}

fn child(bytes: &[u8], at: usize) -> Result<u32, String> {
    let value = bytes
        .get(at..at + 4)
        .ok_or("truncated compressed link index child")?;
    let id = u32at(value, 0);
    if id == 0 {
        return Err("null compressed link index child".into());
    }
    Ok(id)
}

fn delta(bytes: &[u8], at: &mut usize) -> Result<u32, String> {
    let mut n = 0u32;
    for _ in 0..5 {
        let b = *bytes.get(*at).ok_or("truncated area OID delta")?;
        *at += 1;
        n = n
            .checked_mul(128)
            .and_then(|n| n.checked_add((b & 127) as u32))
            .ok_or("area OID delta overflow")?;
        if b & 128 == 0 {
            return Ok(n);
        }
    }
    Err("overlong area OID delta".into())
}

fn append_segment(bytes: &[u8], out: &mut Vec<u32>, limit: usize) -> Result<(), String> {
    if bytes.len() < 9 {
        return Err("truncated area OID segment".into());
    }
    let count = bytes[8] as usize;
    if count == 0 {
        return Err("empty area OID segment".into());
    }
    if out
        .len()
        .checked_add(count)
        .filter(|n| *n <= limit)
        .is_none()
    {
        return Err(format!(
            "SQL row limit: compressed link index exceeds {limit}; result not truncated"
        ));
    }
    let mut oid = u32at(bytes, 4);
    let mut at = 9;
    for i in 0..count {
        if i > 0 {
            oid = oid
                .checked_add(delta(bytes, &mut at)?)
                .ok_or("area OID overflow")?;
        }
        if out.last().is_some_and(|p| *p >= oid) {
            return Err("unordered/overlapping area OID segments".into());
        }
        out.push(oid);
    }
    if at != bytes.len() {
        return Err("trailing bytes in area OID segment".into());
    }
    Ok(())
}

fn intersects(area: u32, lower: Option<Key>, upper: Option<Key>) -> bool {
    lower.map_or(true, |k| k.0 <= area) && upper.map_or(true, |k| area <= k.0)
}

struct Walk<'a> {
    // If supplied, advance along this ordered list as segments are decoded.
    wanted: Option<&'a [u32]>,
    index: (u16, u16),
    area: u32,
    oid_range: Option<(u32, u32)>,
    limit: usize,
    overflow: bool,
    initial_bytes: u64,
    seen: HashSet<u32>,
    oids: Vec<u32>,
}
impl Walk<'_> {
    fn intersects(&self, lower: Option<Key>, upper: Option<Key>) -> bool {
        if !intersects(self.area, lower, upper) { return false; }
        if let Some(wanted) = self.wanted {
            // The child contains segment *starts* between the separators.
            // A segment can still cover a requested OID after its first key.
            let i = lower.map_or(0, |lo| wanted.partition_point(|&id| (self.area, id) <= lo));
            return wanted.get(i).is_some_and(|&id| upper.is_none_or(|hi| (self.area, id) < hi));
        }
        self.oid_range.is_none_or(|(lo, hi)| {
            lower.is_none_or(|k| k <= (self.area, hi))
                && upper.is_none_or(|k| k > (self.area, lo))
        })
    }
    fn append(&mut self, entry: &Segment<'_>) -> Result<(), String> {
        if entry.key.0 != self.area { return Ok(()); }
        let Some((lo, hi)) = self.oid_range else {
            if entry.bytes.get(8).is_some_and(|&n| n as usize > self.limit - self.oids.len()) {
                self.overflow = true;
                return Ok(());
            }
            return append_segment(entry.bytes, &mut self.oids, self.limit);
        };
        if entry.key.1 > hi { return Ok(()); }
        if let Some(ids) = &mut self.wanted {
            *ids = &ids[ids.partition_point(|&id| id < entry.key.1)..];
            if ids.is_empty() { return Ok(()); }
        }
        // A segment can start before lo and still contain lo. Validate the
        // complete delta sequence, but count only matches toward the row limit.
        let mut segment = Vec::new();
        append_segment(entry.bytes, &mut segment, 255)?;
        for oid in segment.into_iter().filter(|id| (lo..=hi).contains(id)) {
            if let Some(ids) = &mut self.wanted {
                while ids.first().is_some_and(|&id| id < oid) {
                    *ids = &ids[1..];
                }
                let Some((&id, rest)) = ids.split_first() else { break };
                if id != oid { continue; }
                *ids = rest;
            }
            if self.oids.last().is_some_and(|last| *last >= oid) {
                return Err("unordered/overlapping area OID segments".into());
            }
            if self.oids.len() >= self.limit {
                self.overflow = true;
                return Ok(());
            }
            self.oids.push(oid);
        }
        Ok(())
    }
    fn visit(
        &mut self,
        tree: &mut MainKey,
        id: u32,
        depth: usize,
        lower: Option<Key>,
        upper: Option<Key>,
    ) -> Result<(), String> {
        crate::execution::check()?;
        if depth >= 32 || self.seen.len() >= 4096 || !self.seen.insert(id) {
            return Err("compressed link index depth/node budget/cycle".into());
        }
        let bytes = tree.block(id, b'L', 1024 * 1024)?;
        if tree.bytes - self.initial_bytes > 64 * 1024 * 1024 {
            return Err("compressed link index byte budget exceeded".into());
        }
        let node = node(&bytes, lower, upper, self.index)?;
        let mut previous = lower;
        for entry in node.segments {
            if let Some(child) = entry.left {
                if self.intersects(previous, Some(entry.key)) {
                    self.visit(tree, child, depth + 1, previous, Some(entry.key))?;
                    if self.overflow { return Ok(()); }
                }
            }
            self.append(&entry)?;
            if self.overflow { return Ok(()); }
            previous = Some(entry.key);
        }
        if let Some(child) = node.right {
            if self.intersects(previous, upper) {
                self.visit(tree, child, depth + 1, previous, upper)?;
            }
        }
        Ok(())
    }
}



impl MainKey {
    /// Enumerate a complete native type-5 index for a large read-only graph.
    /// Reuse its delta decoder and subtree bounds; no document bodies needed.
    pub(in crate::db) fn link_pairs(&mut self, area: u16, attr: u16) -> Result<Option<Vec<(u32, u32)>>, String> {
        if u16at(&self.header, 5) != 0x614 { return Ok(None); }
        let root = self.index_root((area, attr), "compressed link")?
            .ok_or("compressed link index root missing")?;
        fn visit(tree: &mut MainKey, id: u32, index: (u16,u16), depth: usize,
            lower: Option<Key>, upper: Option<Key>, seen: &mut HashSet<u32>, out: &mut Vec<(u32,u32)>) -> Result<(), String> {
            crate::execution::check()?;
            if depth >= 32 || !seen.insert(id) { return Err("compressed link index depth/cycle".into()); }
            let bytes = tree.block(id, b'L', 1024 * 1024)?;
            let node = node(&bytes, lower, upper, index)?;
            let mut previous = lower;
            for entry in node.segments {
                if let Some(child) = entry.left { visit(tree, child, index, depth + 1, previous, Some(entry.key), seen, out)?; }
                let mut ids = Vec::new();
                append_segment(entry.bytes, &mut ids, 255)?;
                for oid in ids {
                    let pair = (entry.key.0, oid);
                    if out.last().is_some_and(|last| *last >= pair) { return Err("unordered/overlapping link pairs".into()); }
                    out.push(pair);
                }
                previous = Some(entry.key);
            }
            if let Some(child) = node.right { visit(tree, child, index, depth + 1, previous, upper, seen, out)?; }
            Ok(())
        }
        let mut pairs = Vec::new();
        if root != 0 { visit(self, root, (area,attr), 0, None, None, &mut HashSet::new(), &mut pairs)?; }
        Ok(Some(pairs))
    }
    /// OIDs alone do not identify an area. A union may include point keys
    /// supplied by an IN list or by a masked range endpoint. Verify them
    /// before merging with hits that already came from a typed index.
    pub(in crate::db) fn area_subset(
        &mut self, area: u16, sorted: &[u32],
    ) -> Result<Vec<u32>, String> {
        if sorted.is_empty() { return Ok(Vec::new()); }
        // Resolved links and nested selections can contain millions of
        // OIDs. Intersect them with the compressed area index in one walk
        // instead of seeking to the start of every document in every volume.
        // Point lookups and older volumes still use the MainKey prefix.
        if sorted.len() > 64 && u16at(&self.header, 5) == 0x614 {
            let span = (sorted[0], sorted[sorted.len() - 1]);
            let (hits, overflow) = self.candidates_page(
                (0xffff, 1), u32::from(area), sorted.len(), Some(span), Some(sorted),
            )?;
            if overflow { return Err("area intersection exceeds input size".into()); }
            return Ok(hits);
        }
        let mut hits = Vec::new();
        for batch in sorted.chunks(1024) {
            crate::execution::check()?;
            let mut entries = self.lookup_many(batch)?;
            self.scan_scalar_prefixes(&mut entries, |_, entry, first| {
                if first.len() < 13 || first[4] != b'C' || u16at(first, 5) != entry.checksum {
                    return Err(format!("MainKey/record header mismatch for OID {}", entry.oid));
                }
                // The count includes repeated fields. As in parse_record_prefix,
                // every nonzero u16 is valid, including counts above 4096.
                if u32at(first, 0) < 6 || u16at(first, 9) == 0 {
                    return Err(format!("invalid C-record prefix for OID {}", entry.oid));
                }
                if u16at(first, 7) == area {
                    hits.push(entry.oid);
                }
                Ok(true)
            })?;
        }
        hits.sort_unstable();
        Ok(hits)
    }

    /// Seek the native area-membership index by (area, first segment OID).
    pub fn area_oid_range(&mut self, area: u16, lower: u32, upper: u32, limit: usize) -> Result<Vec<u32>, String> {
        if lower > upper { return Ok(vec![]); }
        if matches!(u16at(&self.header, 5), 0x611 | 0x612) {
            // These versions have no area-membership index. Preserve their
            // existing MainKey/C-prefix path; do not scan the volume bytes.
            return Ok(self.area_candidates(area, limit)?.into_iter().filter(|id| (lower..=upper).contains(id)).collect());
        }
        self.compressed_candidates_range((0xffff, 1), area as u32, limit, Some((lower, upper)))
    }
    pub fn area_candidates(&mut self, area: u16, limit: usize) -> Result<Vec<u32>, String> {
        if matches!(u16at(&self.header, 5), 0x611 | 0x612) {
            let entries = self.entries(limit)?;
            return self.legacy_area(area, entries);
        }
        self.compressed_candidates((0xffff, 1), area as u32, limit)
    }

    // The implementation skips the area-membership index before 0x614.
    // Use the bounded MainKey tree and C-record prefixes; never scan bytes.
    fn legacy_area(&mut self, area: u16, entries: Vec<super::Entry>) -> Result<Vec<u32>, String> {
        let mut result = Vec::new();
        for entry in entries {
            if entry.block == u32::MAX {
                continue;
            }
            let at = self.record_offset(entry)?;
            let prefix = self.read(at, 13)?;
            if u32at(&prefix, 0) < 6 || u16at(&prefix, 9) == 0 {
                return Err("invalid legacy C-record prefix".into());
            }
            if u16at(&prefix, 7) == area {
                result.push(entry.oid);
            }
        }
        Ok(result)
    }

    /// Field factory for links (type 5).
    pub fn link_candidates(
        &mut self,
        area: u16,
        attribute: u16,
        oid: u32,
        limit: usize,
    ) -> Result<Vec<u32>, String> {
        if matches!(u16at(&self.header, 5), 0x611 | 0x612) {
            let mut result = Vec::new();
            for member in self.area_candidates(area, limit)? {
                let entry = self.lookup(member)?.ok_or("legacy area member missing")?;
                let (_, links) = self.record_links(entry)?;
                if links.contains(&(attribute, oid)) {
                    result.push(member);
                }
            }
            return Ok(result);
        }
        self.compressed_candidates((area, attribute), oid, limit)
    }

    fn compressed_candidates(
        &mut self,
        index: (u16, u16),
        key: u32,
        limit: usize,
    ) -> Result<Vec<u32>, String> {
        self.compressed_candidates_range(index, key, limit, None)
    }
    fn compressed_candidates_range(
        &mut self,
        index: (u16, u16),
        key: u32,
        limit: usize,
        oid_range: Option<(u32, u32)>,
    ) -> Result<Vec<u32>, String> {
        self.bounded_candidates(index, key, limit, oid_range)?
            .ok_or_else(|| {
                format!("SQL row limit: compressed link index exceeds {limit}; result not truncated")
            })
    }

    /// Ask whether the *whole* area fits the direct lookup plan. A larger area
    /// is not an error and must never be treated as a truncated list of OIDs.
    pub(in crate::db) fn small_area(
        &mut self,
        area: u16,
        limit: usize,
    ) -> Result<Option<Vec<u32>>, String> {
        if matches!(u16at(&self.header, 5), 0x611 | 0x612) {
            return self
                .bounded_entries(limit)?
                .map(|entries| self.legacy_area(area, entries))
                .transpose();
        }
        self.bounded_candidates((0xffff, 1), area as u32, limit, None)
    }

    fn bounded_candidates(
        &mut self,
        index: (u16, u16),
        key: u32,
        limit: usize,
        oid_range: Option<(u32, u32)>,
    ) -> Result<Option<Vec<u32>>, String> {
        let (oids, overflow) = self.candidates_page(index, key, limit, oid_range, None)?;
        Ok((!overflow).then_some(oids))
    }

    /// A bounded probe is enough to prove that the area has a visible row.
    /// The caller must fall back to the ordinary query if all these OIDs
    /// are shadowed. Never use the prefix as a complete set of matches.
    pub(in crate::db) fn area_prefix(&mut self, area: u16) -> Result<Option<(Vec<u32>, bool)>, String> {
        if u16at(&self.header, 5) != 0x614 { return Ok(None); }
        self.candidates_page((0xffff, 1), area as u32, 64, Some((0, u32::MAX)), None).map(Some)
    }

    fn candidates_page(
        &mut self,
        index: (u16, u16),
        key: u32,
        limit: usize,
        oid_range: Option<(u32, u32)>,
        wanted: Option<&[u32]>,
    ) -> Result<(Vec<u32>, bool), String> {
        let h = self.header;
        let version = u16at(&h, 5);
        if version != 0x614 {
            return Err(format!(
                "compressed link index for DB40 version {version:#x} is not implemented"
            ));
        }
        let root = self.index_root(index, "compressed link")?
            .ok_or("compressed link index root missing")?;
        let mut walk = Walk {
            wanted,
            index,
            area: key,
            oid_range,
            limit,
            overflow: false,
            initial_bytes: self.bytes,
            seen: HashSet::new(),
            oids: Vec::new(),
        };
        if root != 0 {
            walk.visit(self, root, 0, None, None)?;
        }
        Ok((walk.oids, walk.overflow))
    }

    pub fn validate_area_member(&mut self, oid: u32, area: u16) -> Result<(), String> {
        let entry = self
            .lookup(oid)?
            .ok_or_else(|| format!("compressed link index points to absent/deleted OID {oid}"))?;
        let at = self.record_offset(entry)?;
        let h = self.read(at, 13)?;
        if u32at(&h, 0) < 6 || u16at(&h, 9) == 0 {
            return Err(format!("invalid C-record prefix for OID {oid}"));
        }
        if u16at(&h, 7) != area {
            return Err(format!(
                "compressed link index mismatch for OID {oid}: expected {area}, got {}",
                u16at(&h, 7)
            ));
        }
        Ok(())
    }
}
