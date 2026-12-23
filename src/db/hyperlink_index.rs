//! DB40 fixed-width hyperlink index. This is distinct from reference
//! attributes: each key identifies a target, a bookmark and a source.
use super::{u16at, u32at, MainKey};
use std::collections::{BTreeSet, HashSet};

type Bookmark = [u32; 8];
type Key = (u64, Bookmark, u64);

fn bookmark(text: &str) -> Bookmark {
    let mut out = [0; 8];
    // The on-disk alphabet represents eight groups of seven characters.
    // A missing argument selects all bookmarks; a short argument denotes
    // the all-zero bookmark. A longer argument uses only its first 56 bytes.
    let bytes = encoding_rs::WINDOWS_1251.encode(text).0;
    if let Some(chars) = bytes.get(..56) {
        for (value, group) in out.iter_mut().zip(chars.as_chunks::<7>().0) {
            *value = group.iter().fold(0u32, |word, c| {
                let digit = match c {
                    b'0'..=b'9' => c - b'0',
                    b'A'..=b'Z' => c - b'A' + 10,
                    b'a'..=b'z' => c - b'a' + 10,
                    _ => 0,
                };
                (word << 5).wrapping_add(digit as u32)
            });
        }
    }
    out
}

fn key(bytes: &[u8], at: usize) -> Key {
    let number = |i| u64::from(u32at(bytes, i)) | (u64::from(u32at(bytes, i + 4)) << 32);
    (
        number(at),
        std::array::from_fn(|i| u32at(bytes, at + 16 + i * 4)),
        number(at + 8),
    )
}

impl MainKey {
    pub(in crate::db) fn hyperlink_sources(
        &mut self,
        target: u32,
        label: Option<&str>,
    ) -> Result<Vec<u32>, String> {
        const INDEX: (u16, u16) = (u16::MAX, 3);
        let Some(root) = self.index_root(INDEX, "hyperlink")?.filter(|&r| r != 0) else {
            return Ok(Vec::new());
        };
        let label = label.map(bookmark);
        let first = (u64::from(target), label.unwrap_or([0; 8]), 0);
        let last = (u64::from(target), label.unwrap_or([u32::MAX; 8]), u64::MAX);
        let mut hits = BTreeSet::new();
        let mut visited = HashSet::new();
        let mut todo = vec![(root, None::<Key>, None::<Key>, 0)];
        while let Some((id, mut lower, upper, depth)) = todo.pop() {
            crate::execution::check()?;
            if id == 0 || depth > 64 || !visited.insert(id) {
                return Err("invalid hyperlink index child or cycle".into());
            }
            let node = self.block(id, b'L', 1024 * 1024)?;
            if node.len() < 7 || (u16at(&node, 2), u16at(&node, 0)) != INDEX {
                return Err("not a hyperlink index node".into());
            }
            let count = usize::from(u16at(&node, 4));
            let child_bytes = if node[6] == 0 { 0 } else { 4 };
            let stride = 48 + child_bytes;
            if 7 + child_bytes + count * stride > node.len() {
                return Err("truncated hyperlink index node".into());
            }
            // Internal nodes carry real keys, not just separators. Only
            // visit subtrees overlapping the target/bookmark prefix.
            for i in 0..=count {
                let at = 7 + i * stride;
                let current = if i == count {
                    upper
                } else {
                    let k = key(&node, at + child_bytes);
                    if lower.is_some_and(|lo| lo >= k) || upper.is_some_and(|hi| hi <= k) {
                        return Err("unordered hyperlink index".into());
                    }
                    if first <= k && k <= last {
                        if let Ok(oid) = u32::try_from(k.2) {
                            hits.insert(oid);
                            if hits.len() > crate::ks::sql::MAX_INDEX_CANDIDATES {
                                return Err("hyperlink index candidate limit".into());
                            }
                        }
                    }
                    Some(k)
                };
                if child_bytes != 0
                    && lower.is_none_or(|lo| lo < last)
                    && current.is_none_or(|hi| first < hi)
                {
                    todo.push((u32at(&node, at), lower, current, depth + 1));
                }
                lower = current;
            }
        }
        Ok(hits.into_iter().collect())
    }
}
