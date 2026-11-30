//! DB40 0x614 compressed links: field indexes and K(0xffff,1) area membership.
//! 005f3cca / 005d1880 / 0081f6c0. No name-field or file-scan fallback.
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

struct Walk {
    index: (u16, u16),
    area: u32,
    oid_range: Option<(u32, u32)>,
    limit: usize,
    initial_bytes: u64,
    seen: HashSet<u32>,
    oids: Vec<u32>,
}
impl Walk {
    fn intersects(&self, lower: Option<Key>, upper: Option<Key>) -> bool {
        if !intersects(self.area, lower, upper) { return false; }
        self.oid_range.is_none_or(|(lo, hi)| {
            lower.is_none_or(|k| k <= (self.area, hi))
                && upper.is_none_or(|k| k > (self.area, lo))
        })
    }
    fn append(&mut self, entry: &Segment<'_>) -> Result<(), String> {
        if entry.key.0 != self.area { return Ok(()); }
        let Some((lo, hi)) = self.oid_range else {
            return append_segment(entry.bytes, &mut self.oids, self.limit);
        };
        if entry.key.1 > hi { return Ok(()); }
        // A segment can start before lo and still contain lo. Validate the
        // complete delta sequence, but count only matches toward the row limit.
        let mut segment = Vec::new();
        append_segment(entry.bytes, &mut segment, 255)?;
        for oid in segment.into_iter().filter(|id| (lo..=hi).contains(id)) {
            if self.oids.last().is_some_and(|last| *last >= oid) {
                return Err("unordered/overlapping area OID segments".into());
            }
            if self.oids.len() >= self.limit {
                return Err(format!("SQL row limit: compressed link index exceeds {}; result not truncated", self.limit));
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
                }
            }
            self.append(&entry)?;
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

#[cfg(test)]
mod oid_range_tests {
    use super::*;

    fn pair_fixture(cycle: bool) -> MainKey {
        let mut image = vec![0; 4096];
        image[..4].copy_from_slice(b"DB40");
        image[5..7].copy_from_slice(&0x614u16.to_le_bytes());
        image[19..21].copy_from_slice(&128u16.to_le_bytes());
        image[21..23].copy_from_slice(&1u16.to_le_bytes());
        image[417..421].copy_from_slice(&10u32.to_le_bytes());
        image[421] = b'K'; image[430..432].copy_from_slice(&0xffffu16.to_le_bytes());
        let geometry = MainKey::from_image(std::sync::Arc::new(image.clone())).unwrap();
        let mut put = |block, rows: &[(u32, &[u32])], children: Option<&[u32]>| {
            let mut bytes = Vec::new();
            for n in [3u16, 7, rows.len() as u16] { bytes.extend(n.to_le_bytes()); }
            bytes.push(u8::from(children.is_some()));
            let base = 7 + rows.len() * 2;
            bytes.resize(base, 0);
            for (i, (key, ids)) in rows.iter().enumerate() {
                if let Some(c) = children { bytes.extend(c[i].to_le_bytes()); }
                bytes.extend(key.to_le_bytes()); bytes.extend(ids[0].to_le_bytes()); bytes.push(ids.len() as u8);
                for w in ids.windows(2) { assert!(w[1]-w[0]<128); bytes.push((w[1]-w[0]) as u8); }
                let end = (bytes.len()-base) as u16;
                bytes[7+i*2..9+i*2].copy_from_slice(&end.to_le_bytes());
            }
            if let Some(c) = children { bytes.extend(c[rows.len()].to_le_bytes()); }
            let at = geometry.offset(block) as usize;
            image[at..at+4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
            image[at+4] = b'L'; image[at+7..at+7+bytes.len()].copy_from_slice(&bytes);
        };
        put(2, &[(2, &[10])], Some(&[if cycle { 2 } else { 3 }, 4]));
        put(3, &[(1, &[100,120])], None);
        put(4, &[(2, &[20]), (3, &[50,60])], None);
        let mut tree = MainKey::from_image(std::sync::Arc::new(image)).unwrap();
        let mut directory = tree.directory.to_vec();
        directory.extend([0u8,0]); directory.extend(2u32.to_le_bytes());
        directory.extend(7u16.to_le_bytes()); directory.extend(3u16.to_le_bytes());
        tree.directory = directory.into();
        tree
    }

    #[test]
    fn complete_link_index_matches_point_probes_and_rejects_cycles() {
        let mut tree = pair_fixture(false);
        let pairs = tree.link_pairs(7,3).unwrap().unwrap();
        assert_eq!(pairs, vec![(1,100),(1,120),(2,10),(2,20),(3,50),(3,60)]);
        for key in [0,1,2,3,4,u32::MAX] {
            let expected = pairs.iter().filter(|p|p.0==key).map(|p|p.1).collect::<Vec<_>>();
            assert_eq!(tree.link_candidates(7,3,key,100).unwrap(), expected);
        }
        assert!(pair_fixture(true).link_pairs(7,3).unwrap_err().contains("cycle"));
    }

    fn walk(lower: u32, upper: u32, limit: usize) -> Walk {
        Walk { index: (0xffff, 1), area: 7, oid_range: Some((lower, upper)), limit,
            initial_bytes: 0, seen: HashSet::new(), oids: Vec::new() }
    }

    #[test]
    fn subtree_bounds_keep_segments_straddling_the_lower_oid() {
        let w = walk(150, 200, 100);
        assert!(w.intersects(Some((7, 100)), Some((7, 160))));
        assert!(w.intersects(None, Some((7, 151))));
        assert!(!w.intersects(None, Some((7, 150))));
        assert!(w.intersects(Some((7, 199)), None));
        assert!(!w.intersects(Some((7, 201)), None));
        assert!(!w.intersects(Some((8, 1)), None));
        assert!(!w.intersects(None, Some((6, u32::MAX))));
    }

    #[test]
    fn segment_range_filters_deltas_and_limits_matches() {
        // Native compressed segment: area 7, first OID 100, deltas 40 and 20.
        let bytes = [7,0,0,0,100,0,0,0,3,40,20];
        let entry = Segment { key: (7,100), bytes: &bytes, left: None };
        let mut w = walk(140, 160, 2);
        w.append(&entry).unwrap();
        assert_eq!(w.oids, [140,160]);
        assert!(walk(140,160,1).append(&entry).unwrap_err().contains("row limit"));
        let mut w = walk(141,159,0);
        w.append(&entry).unwrap();
        assert!(w.oids.is_empty());
        let malformed = Segment { bytes: &bytes[..10], ..entry };
        assert!(walk(150,200,5).append(&malformed).unwrap_err().contains("truncated"));
    }

    #[test]
    #[ignore = "Read-only full-volume check; requires CODEX_TEST_DB4_FILE and CODEX_TEST_AREA"]
    fn range_seek_equals_filtering_complete_membership_index() {
        let path = std::env::var("CODEX_TEST_DB4_FILE").unwrap();
        let area = std::env::var("CODEX_TEST_AREA").unwrap().parse().unwrap();
        let mut tree = MainKey::open(Path::new(&path)).unwrap();
        let all = tree.area_candidates(area, 8_000_000).unwrap();
        assert!(all.len()>1000, "Use a representative populated area");
        let mut intervals = vec![(0,0),(u32::MAX,u32::MAX),(100,99)];
        // Exercise both ends, inner segments and multiple B-tree branches.
        for pos in [0,1,254,255,256,all.len()/3,all.len()/2,all.len()-2,all.len()-1] {
            let id=all[pos];
            for radius in [0,1,100,1000] {
                intervals.push((id.saturating_sub(radius),id.saturating_add(radius)));
            }
        }
        for (lo,hi) in &intervals {
            let expected = all.iter().copied().filter(|id| (*lo..=*hi).contains(id)).collect::<Vec<_>>();
            let actual=tree.area_oid_range(area,*lo,*hi,expected.len()).unwrap();
            assert_eq!(actual,expected,"range {lo}..={hi}");
        }
        println!("{} members, {} range comparisons passed",all.len(),intervals.len());
    }
    use std::path::Path;
}

impl MainKey {
    /// Enumerate a complete native type-5 index for a large read-only graph.
    /// Reuse its delta decoder and subtree bounds; no document bodies needed.
    pub(in crate::db) fn link_pairs(&mut self, area: u16, attr: u16) -> Result<Option<Vec<(u32, u32)>>, String> {
        if u16at(&self.header, 5) != 0x614 { return Ok(None); }
        let mut root = None;
        if self.directory.len() % 10 != 0 { return Err("invalid index directory size".into()); }
        for entry in self.directory.chunks_exact(10) {
            if u16at(entry, 6) == area && u16at(entry, 8) == attr {
                if root.replace(u32at(entry, 2)).is_some() { return Err("duplicate compressed link index root".into()); }
            }
        }
        let root = root.ok_or("compressed link index root missing")?;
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
        let h = self.header;
        if matches!(u16at(&h, 5), 0x611 | 0x612) {
            // Native 005f3c8e skips the area-membership index before 0x614.
            // Use the bounded MainKey tree and C-record prefixes; never scan bytes.
            let mut result = Vec::new();
            for entry in self.entries(limit)? {
                if entry.block == u32::MAX {
                    continue;
                }
                let at = self.record_offset(entry)?;
                let prefix = self.read(at, 13)?;
                if u32at(&prefix, 0) < 6 || !(1..=4096).contains(&u16at(&prefix, 9)) {
                    return Err("invalid legacy C-record prefix".into());
                }
                if u16at(&prefix, 7) == area {
                    result.push(entry.oid);
                }
            }
            return Ok(result);
        }
        self.compressed_candidates((0xffff, 1), area as u32, limit)
    }

    /// Native type 5 factory 006f8200, registered at 008dda30.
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
        let h = self.header;
        let version = u16at(&h, 5);
        if version != 0x614 {
            return Err(format!(
                "compressed link index for DB40 version {version:#x} is not implemented"
            ));
        }
        let roots = self.directory.clone();
        if roots.len() % 10 != 0 {
            return Err("invalid index directory size".into());
        }
        let mut root = None;
        for c in roots.chunks_exact(10) {
            if u16at(c, 6) == index.0 && u16at(c, 8) == index.1 {
                if root.replace(u32at(c, 2)).is_some() {
                    return Err("duplicate compressed link index root".into());
                }
            }
        }
        let root = root.ok_or("compressed link index root missing")?;
        let mut walk = Walk {
            index,
            area: key,
            oid_range,
            limit,
            initial_bytes: self.bytes,
            seen: HashSet::new(),
            oids: Vec::new(),
        };
        if root != 0 {
            walk.visit(self, root, 0, None, None)?;
        }
        Ok(walk.oids)
    }

    pub fn validate_area_member(&mut self, oid: u32, area: u16) -> Result<(), String> {
        let entry = self
            .lookup(oid)?
            .ok_or_else(|| format!("compressed link index points to absent/deleted OID {oid}"))?;
        let at = self.record_offset(entry)?;
        let h = self.read(at, 13)?;
        if u32at(&h, 0) < 6 || !(1..=4096).contains(&u16at(&h, 9)) {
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
