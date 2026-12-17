//! Copy-on-write insertion into native B-trees. Only nodes on changed paths are
//! replaced. Additive updates use the same path; key removal and deletions use
//! the index-delta builder.
use super::*;
use crate::db::mainkey::{MainKey, WriterNode};
use std::cmp::Ordering;
#[path = "writer_remove.rs"]
mod remove;
pub(super) fn delete(
    path: &Path,
    oid: u32,
    hole: bool,
    base: std::sync::Arc<Vec<u8>>,
) -> Result<Option<Vec<u8>>, String> {
    // A variable-length separator can grow during deletion and overflow its
    // parent. Rebuild that unusual index using the existing checked path.
    match remove::delete(path, oid, hole, base) {
        Err(e) if e == "DB40 index node overflow" || e == REBUILD_NUMERIC => Ok(None),
        other => other,
    }
}

pub(super) const REBUILD_NUMERIC: &str = "numeric index needs a complete merge";

fn compare(kind: u16, a: &[u8], b: &[u8]) -> Result<Ordering, String> {
    if kind==14 {
        return Ok(crate::db::mainkey::word_index::key(a)?.cmp(&crate::db::mainkey::word_index::key(b)?));
    }
    let min = match kind {
        0 => 10,
        1 => 8,
        2 | 3 => 4,
        5 => 9,
        12 => 12,
        13 => 36,
        _ => return Err("unsupported insert index kind".into()),
    };
    if a.len() < min || b.len() < min {
        return Err("short insert index key".into());
    }
    Ok(match kind {
        0 => u32at(a, 0).cmp(&u32at(b, 0)),
        5 => (u32at(a, 0), u32at(a, 4)).cmp(&(u32at(b, 0), u32at(b, 4))),
        1 => (u16at(a, 0), a[2], a[3], u32at(a, 4)).cmp(&(u16at(b, 0), b[2], b[3], u32at(b, 4))),
        2 => a[4..]
            .cmp(&b[4..])
            .then_with(|| u32at(a, 0).cmp(&u32at(b, 0))),
        3 => number_string_cmp(a, b),
        12 => a[4..]
            .cmp(&b[4..])
            .then_with(|| u32at(a, 0).cmp(&u32at(b, 0))),
        13 => decimal_cmp(&a[4..], &b[4..]).then_with(|| u32at(a, 0).cmp(&u32at(b, 0))),
        _ => unreachable!(),
    })
}
struct Tree<'a> {
    index: &'a mut MainKey,
    image: &'a mut Image,
    area: u16,
    attr: u16,
    kind: u16,
    staged: BTreeMap<u32, WriterNode>,
}

// Registry title changes touch only the affected word ranges. Some historical
// config catalogs have unreadable unrelated word nodes; rebuilding the entire
// dictionary would unnecessarily make an ordinary settings update depend on them.
pub(in crate::db::writer) fn registry_words(index:&mut MainKey,image:&mut Image,root:u32,changes:&[Record],deletions:&[(u32,bool)],unindexed_titles:&BTreeSet<u32>)->Result<u32,String>{
    use crate::db::mainkey::word_index;
    let mut words=BTreeMap::<Vec<u8>,(BTreeSet<u32>,BTreeSet<u32>)>::new();
    for oid in changes.iter().filter_map(|r|r.integer(1024)).chain(deletions.iter().map(|x|x.0)) {
        if unindexed_titles.contains(&oid) {continue;}
        let old=index.lookup(oid)?.map(|e|index.record(e)).transpose()?;
        let new=changes.iter().find(|r|r.integer(1024)==Some(oid));
        let before=old.as_ref().and_then(|r|r.string(1));
        let after=new.and_then(|r|r.string(1));
        if before==after {continue;}
        for w in before.map(super::super::user_index::words).unwrap_or_default(){words.entry(w).or_default().0.insert(oid);}
        for w in after.map(super::super::user_index::words).unwrap_or_default(){words.entry(w).or_default().1.insert(oid);}
    }
    if words.is_empty(){return Ok(root);}
    let mut tree=Tree{index,image,area:65535,attr:2,kind:14,staged:BTreeMap::new()};
    fn collect(tree:&mut Tree,id:u32,word:&[u8],depth:usize,out:&mut Vec<Vec<u8>>)->Result<(),String>{
        if id==0{return Ok(());}
        if depth>=32{return Err("registry word index depth".into());}
        let n=tree.load(id)?;
        for i in 0..=n.keys.len(){
            let lower=if i==0{None}else{Some(word_index::key(&n.keys[i-1])?.0)};
            let upper=if i==n.keys.len(){None}else{Some(word_index::key(&n.keys[i])?.0)};
            if !n.children.is_empty() && lower.is_none_or(|w|w<=word) && upper.is_none_or(|w|w>=word){collect(tree,n.children[i],word,depth+1,out)?;}
            if i<n.keys.len() && upper==Some(word){out.push(n.keys[i].clone());}
        }
        Ok(())
    }
    let mut root=root;
    for (word,(remove,add)) in words {
        let mut keys=Vec::new();
        if let Err(e) = collect(&mut tree,root,&word,0,&mut keys) {
            // Registry queries use the name/parent/value indexes, not the
            // document full-text dictionary. Historical config.db4 files can
            // retain an unreadable compressed dictionary page. Native writes
            // still persist these settings while leaving that page unchanged.
            // Collection is read-only: no part of this word's update has been
            // staged. Preserve the page and report the defect; never accept
            // unchecked bytes or apply this policy to document indexes.
            if e == "invalid compressed index sizes" {
                crate::runtime_logs::error("registry word index", &format!(
                    "config.db4: {}: {e}; retained existing dictionary page; registry field indexes are updated separately",
                    crate::db::decode(&word)));
                continue;
            }
            return Err(format!("registry word {}: {e}",crate::db::decode(&word)));
        }
        let mut postings=BTreeMap::new();
        for k in &keys {
            for (oid,weight) in word_index::postings(k)? {if postings.insert(oid,weight).is_some(){return Err("overlapping registry word postings".into());}}
        }
        for oid in remove {postings.remove(&oid);}
        for oid in add {postings.insert(oid,0x600);}
        for k in keys {let (next,removed)=tree.remove(root,&k)?;if !removed{return Err("registry word key disappeared".into());}root=next;}
        let postings=postings.into_iter().collect::<Vec<_>>();
        for entry in super::super::user_index::encoded_entries(&word,&postings){root=tree.upsert(root,entry)?;}
    }
    Ok(root)
}
impl Tree<'_> {
    fn size(&self) -> Option<usize> {
        match self.kind {
            0 => Some(10),
            1 => Some(8),
            12 => Some(12),
            13 => Some(36),
            _ => None,
        }
    }
    fn load(&mut self, id: u32) -> Result<WriterNode, String> {
        let node = self.load_native(id)?;
        if self.kind == 3 {
            // Historical number-string leaves can contain several runs with
            // different collation. The native writer places a new key between
            // its immediate neighbours without reordering the other OIDs.
            // Never relax pivot routing or tolerate short or duplicate keys.
            let mut distinct = BTreeSet::new();
            for key in &node.keys {
                if key.len() < 4 || u32at(key, 0) == 0 {
                    return Err("invalid number-string index key".into());
                }
                if !distinct.insert(key.as_slice()) || !crate::db::word_tokens::is_text_key(&key[4..]) {
                    return Err(REBUILD_NUMERIC.into());
                }
            }
            if node.children.is_empty() {
                return Ok(node);
            }
        }
        for pair in node.keys.windows(2) {
            if compare(self.kind, &pair[0], &pair[1])? != Ordering::Less {
                if self.kind == 3 {
                    return Err(REBUILD_NUMERIC.into());
                }
                return Err(format!(
                    "unordered insert index node {id}, area {}, attribute {}, kind {}",
                    self.area, self.attr, self.kind
                ));
            }
        }
        Ok(node)
    }
    fn load_native(&mut self, id: u32) -> Result<WriterNode, String> {
        let node = if let Some(n) = self.staged.get(&id) {
            n.clone()
        } else {
            self.index
                .writer_node(id, self.area, self.attr, self.size())?
        };
        Ok(node)
    }
    fn save(&mut self, n: WriterNode) -> Result<u32, String> {
        let id = self.image.node(
            self.area,
            self.attr,
            &n.keys,
            &n.children,
            self.size().is_none(),
        )?;
        self.staged.insert(id, n);
        Ok(id)
    }
    fn position(&self, keys: &[Vec<u8>], key: &[u8]) -> Result<Result<usize, usize>, String> {
        if self.kind == 3 {
            // A key in another run may be outside the binary search path.
            if let Some(i) = keys.iter().position(|candidate| candidate == key) {
                return Ok(Ok(i));
            }
        }
        let (mut low, mut high) = (0, keys.len());
        while low < high {
            let mid = low + (high - low) / 2;
            match compare(self.kind, &keys[mid], key)? {
                Ordering::Less => low = mid + 1,
                Ordering::Greater => high = mid,
                Ordering::Equal => return Ok(Ok(mid)),
            }
        }
        if self.kind == 3
            && ((low > 0 && compare(self.kind, &keys[low - 1], key)? != Ordering::Less)
                || (low < keys.len() && compare(self.kind, key, &keys[low])? != Ordering::Less))
        {
            return Err(REBUILD_NUMERIC.into());
        }
        Ok(Err(low))
    }
    fn upsert(&mut self, root: u32, key: Vec<u8>) -> Result<u32, String> {
        let (left, split) = self.insert(root, key, 0, &mut BTreeSet::new())?;
        if let Some((pivot, right)) = split {
            self.save(WriterNode {
                keys: vec![pivot],
                children: vec![left, right],
            })
        } else {
            Ok(left)
        }
    }
    fn insert(
        &mut self,
        id: u32,
        key: Vec<u8>,
        depth: usize,
        seen: &mut BTreeSet<u32>,
    ) -> Result<(u32, Option<(Vec<u8>, u32)>), String> {
        if depth >= 32 || (id != 0 && !seen.insert(id)) {
            return Err("insert index cycle/depth".into());
        }
        if id == 0 {
            return Ok((
                self.save(WriterNode {
                    keys: vec![key],
                    children: vec![],
                })?,
                None,
            ));
        }
        let mut n = self.load(id)?;
        match self.position(&n.keys, &key)? {
            Ok(i) => {
                if n.keys[i] == key {
                    return Ok((id, None));
                }
                n.keys[i] = key;
            }
            Err(i) if n.children.is_empty() => n.keys.insert(i, key),
            Err(i) => {
                let (child, split) = self.insert(n.children[i], key, depth + 1, seen)?;
                if child == n.children[i] && split.is_none() {
                    return Ok((id, None));
                }
                n.children[i] = child;
                if let Some((pivot, right)) = split {
                    if self.kind == 3 && self.position(&n.keys, &pivot)? != Err(i) {
                        return Err(REBUILD_NUMERIC.into());
                    }
                    n.keys.insert(i, pivot);
                    n.children.insert(i + 1, right);
                }
            }
        }
        self.image.release_frame(id, b'L')?;
        self.staged.remove(&id);
        let bytes = 7
            + n.keys.iter().map(Vec::len).sum::<usize>()
            + if self.size().is_none() {
                n.keys.len() * 2
            } else {
                0
            }
            + n.children.len() * 4;
        if bytes <= if self.kind == 14 {4085} else {4089} {
            return Ok((self.save(n)?, None));
        }
        let middle = n.keys.len() / 2;
        if middle == 0 || middle + 1 >= n.keys.len() {
            return Err("DB40 inserted key exceeds node capacity".into());
        }
        if self.kind == 3 {
            // Never promote a separator which would route an existing key
            // to the wrong child of a split historical leaf.
            let pivot = &n.keys[middle];
            if n.keys[..middle].iter().any(|k| number_string_cmp(k, pivot) != Ordering::Less)
                || n.keys[middle + 1..].iter().any(|k| number_string_cmp(k, pivot) != Ordering::Greater)
            {
                return Err(REBUILD_NUMERIC.into());
            }
        }
        let right_keys = n.keys.split_off(middle + 1);
        let pivot = n.keys.pop().unwrap();
        let right_children = if n.children.is_empty() {
            vec![]
        } else {
            n.children.split_off(middle + 1)
        };
        let left = self.save(n)?;
        let right = self.save(WriterNode {
            keys: right_keys,
            children: right_children,
        })?;
        Ok((left, Some((pivot, right))))
    }
    fn predecessor(&mut self, mut id: u32, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let mut seen = BTreeSet::new();
        let mut found = None;
        while id != 0 {
            if seen.len() >= 32 || !seen.insert(id) {
                return Err("insert predecessor cycle/depth".into());
            }
            let n = self.load(id)?;
            let at = match self.position(&n.keys, key)? {
                Ok(i) => i + 1,
                Err(i) => i,
            };
            if at > 0 {
                found = Some(n.keys[at - 1].clone());
            }
            if n.children.is_empty() {
                break;
            }
            id = n.children[at];
        }
        Ok(found)
    }
    fn link(&mut self, mut root: u32, group: u32, oid: u32) -> Result<u32, String> {
        let mut bound = group.to_le_bytes().to_vec();
        bound.extend(oid.to_le_bytes());
        bound.push(1);
        let previous = self
            .predecessor(root, &bound)?
            .filter(|v| u32at(v, 0) == group);
        let mut ids = if let Some(p) = previous {
            groups(&[p])?.remove(&group).unwrap()
        } else {
            vec![]
        };
        match ids.binary_search(&oid) {
            Ok(_) => return Ok(root),
            Err(at) => ids.insert(at, oid),
        }
        for key in linked_items(BTreeMap::from([(group, ids)])) {
            root = self.upsert(root, key)?;
        }
        Ok(root)
    }
}

fn presence(bytes: Option<&[u8]>, oid: u32) -> Result<Vec<u8>, String> {
    let Some(bytes) = bytes else {
        return Ok(oid_map(std::iter::once(oid)));
    };
    edit_presence(bytes, oid, true)
}

fn edit_presence(bytes: &[u8], oid: u32, insert: bool) -> Result<Vec<u8>, String> {
    let mut at = 0;
    let mut previous = None;
    let target = oid >> 11;
    let mut bucket = None;
    let mut ids = Vec::new();
    loop {
        let head = bytes.get(at..at + 4).ok_or("truncated OID presence map")?;
        let raw = u32at(head, 0);
        if raw == u32::MAX {
            break;
        }
        let group = raw & 0x7fff_ffff;
        if previous.is_some_and(|p| p >= group) || group > (u32::MAX >> 11) {
            return Err("unordered DB40 OID presence map".into());
        }
        previous = Some(group);
        let start = at;
        if group > target && bucket.is_none() {
            // A missing bucket belongs immediately before the next one.
            bucket = Some((start, start));
        }
        at += 4;
        if raw & 0x8000_0000 != 0 {
            let count = u16at(
                bytes
                    .get(at..at + 2)
                    .ok_or("truncated OID presence length")?,
                0,
            ) as usize;
            at += 2;
            let data = bytes
                .get(at..at + count)
                .ok_or("truncated compressed OID map")?;
            at += count;
            if group == target {
                let (mut pos, mut offset) = (0, 0u32);
                loop {
                    if *data.get(pos).ok_or("OID map terminator absent")? == 0 {
                        // Native sparse buckets may start with offset zero.
                        // The terminator is a separate final byte.
                        pos += 1;
                        if pos == 1 && pos < data.len() {
                            ids.push(0u16);
                            continue;
                        }
                        break;
                    }
                    let mut delta = 0u32;
                    let mut done = false;
                    for _ in 0..5 {
                        let b = *data.get(pos).ok_or("truncated OID map delta")?;
                        pos += 1;
                        delta = delta
                            .checked_mul(128)
                            .and_then(|n| n.checked_add((b & 127) as u32))
                            .ok_or("OID delta overflow")?;
                        if b & 128 == 0 {
                            done = true;
                            break;
                        }
                    }
                    if !done || delta == 0 {
                        return Err("invalid OID presence delta".into());
                    }
                    offset = offset.checked_add(delta).ok_or("OID offset overflow")?;
                    if offset >= 2048 {
                        return Err("OID offset outside bucket".into());
                    }
                    ids.push(offset as u16);
                }
                if pos != data.len() {
                    return Err("trailing OID presence delta".into());
                }
            }
        } else {
            let bits = bytes.get(at..at + 256).ok_or("truncated OID bitmap")?;
            at += 256;
            if group == target {
                for n in 0..2048 {
                    if bits[n / 8] & (1 << (n % 8)) != 0 {
                        ids.push(n as u16);
                    }
                }
            }
        }
        if group == target {
            bucket = Some((start, at));
        }
    }
    let slot = (oid & 2047) as u16;
    match (insert, ids.binary_search(&slot)) {
        (true, Err(pos)) => ids.insert(pos, slot),
        (false, Ok(pos)) => { ids.remove(pos); }
        (true, Ok(_)) => return Err("duplicate OID presence insert".into()),
        (false, Err(_)) => return Err("DB40 deleted OID absent from bucket".into()),
    }
    // B-tree inserts are not limited to the right edge. Replace only the
    // affected 2048-ID bucket (its representation or size can change).
    // Preserve the following buckets, never their old padding.
    let (start, end) = bucket.unwrap_or((at, at));
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..start]);
    push_oid_bucket(&mut out, target, &ids);
    out.extend_from_slice(&bytes[end..at]);
    Ok(finish_oid_map(out))
}

fn replace_directory(
    image: &mut Image,
    roots: BTreeMap<(u16, u16), (u16, u32)>,
) -> Result<(), String> {
    image.release_frame(u32at(&image.bytes, 15), b'K')?;
    let mut directory = Vec::with_capacity(roots.len() * 10);
    for ((area, attr), (generation, root)) in roots {
        directory.extend(generation.to_le_bytes());
        directory.extend(root.to_le_bytes());
        directory.extend(area.to_le_bytes());
        directory.extend(attr.to_le_bytes());
    }
    let root = image.frame(b'K', &directory)?.0;
    image.bytes[15..19].copy_from_slice(&root.to_le_bytes());
    Ok(())
}

pub(super) fn append(
    path: &Path,
    record: &Record,
    base: std::sync::Arc<Vec<u8>>,
) -> Result<Option<Vec<u8>>, String> {
    check_volume_budget(path)?;
    let oid = record
        .integer(1024)
        .filter(|v| *v != 0)
        .ok_or("DB40 insert OID missing")?;
    let mut index = MainKey::from_image(base.clone())?;
    let entry = index.lookup_including_deleted(oid)?;
    let previous = entry
        .filter(|e| e.block != u32::MAX)
        .map(|e| index.record(e))
        .transpose()?;
    if previous.as_ref().is_some_and(|r| r.area != record.area) {
        return Err("DB40 cannot change object area".into());
    }
    let (header, directory) = index.writer_parts();
    let mut roots = BTreeMap::new();
    for d in directory.chunks_exact(10) {
        if roots
            .insert((u16at(d, 6), u16at(d, 8)), (u16at(d, 0), u32at(d, 2)))
            .is_some()
        {
            return Err("duplicate DB40 index directory".into());
        }
    }
    // An explicit write of the same object advances only the MainKey
    // generation. Keep the checked transaction and publication, but leave
    // the record, its B-tree path, OID map and secondary postings in place.
    // Program records still need the usual compatibility/index checks.
    if previous.as_ref() == Some(record) && !super::kod::has_programs(record.area) {
        let main = roots.get_mut(&(65535, 0)).ok_or("MainKey root missing")?;
        main.0 = main.0.wrapping_add(1);
        let mut image = Image::new(base.as_ref().clone())?;
        replace_directory(&mut image, roots)?;
        return Ok(Some(image.bytes));
    }
    let dictionary = roots.get(&(65535, 2)).is_some_and(|r| r.1 != 0);
    if dictionary && (previous.is_some() || super::kod::executable(record.area)) {
        // Replacements and executable profiles retain the full merge path.
        return Ok(None);
    }
    let schema = crate::db::writer::cascade::read_schema(&mut index)?;
    let area = schema
        .areas
        .get(&record.area)
        .ok_or("DB40 target area missing")?;
    let one = BTreeMap::from([(oid, record.clone())]);
    let old_records = previous
        .as_ref()
        .map(|r| BTreeMap::from([(oid, r.clone())]))
        .unwrap_or_default();
    let mut additions = Vec::new();
    for field in area.fields.values().filter(|f| f.flags & 1 != 0) {
        if field_changes(previous.as_ref(), Some(record), field) == 0 {
            continue;
        }
        let old_root = roots
            .get(&(record.area, field.id))
            .copied()
            .unwrap_or((0, 0));
        if field.kind == 4 {
            if old_root.1 != 0 {
                return Err("DB40 populated CTF index rewrite is not implemented".into());
            }
            continue;
        }
        let (old_items, _) = field_items(&old_records, record.area, field)?;
        let (new_items, _) = field_items(&one, record.area, field)?;
        if old_items.iter().any(|key| !new_items.contains(key)) {
            return Ok(None);
        }
        let keys = new_items
            .into_iter()
            .filter(|key| !old_items.contains(key))
            .collect::<Vec<_>>();
        if !keys.is_empty() {
            additions.push((field, old_root, keys));
        }
    }
    let mut image = Image::new(base.as_ref().clone())?;
    if image.bytes[..289] != header {
        return Err("DB40 header changed during insert".into());
    }
    let new_presence = if entry.is_none() {
        let old = index.writer_presence()?;
        // A missing map on a populated file must be built from all keys.
        if old.is_none() && index.max_oid()?.is_some() {
            return Ok(None);
        }
        Some(presence(old.as_deref(), oid)?)
    } else {
        None
    };
    if dictionary {
        // An ordinary insert may be a binary attachment without title words.
        // Use the same checked word-profile update as a full merge, while
        // editing only the affected paths of the other indexes.
        user_index::update(
            &mut index, &mut image, &mut roots, &schema,
            &old_records, &one, &BTreeSet::from([oid]),
        )?;
    }
    if let Some(old) = entry.filter(|e| e.block != u32::MAX) {
        image.release_frame(old.block, b'C')?;
    }
    let (block, crc) = image.frame(b'C', &encode_record(record)?)?;
    let mut key = oid.to_le_bytes().to_vec();
    key.extend(block.to_le_bytes());
    key.extend(crc.to_le_bytes());
    let mut tree = Tree {
        index: &mut index,
        image: &mut image,
        area: 65535,
        attr: 0,
        kind: 0,
        staged: BTreeMap::new(),
    };
    let generation = roots
        .get(&(65535, 0))
        .ok_or("MainKey root missing")?
        .0
        .wrapping_add(1);
    let root = tree.upsert(roots[&(65535, 0)].1, key)?;
    roots.insert((65535, 0), (generation, root));
    if previous.is_none() {
        let old = roots.get(&(65535, 1)).copied().unwrap_or((0, 0));
        let mut tree = Tree {
            index: &mut index,
            image: &mut image,
            area: 65535,
            attr: 1,
            kind: 5,
            staged: BTreeMap::new(),
        };
        let root = tree.link(old.1, record.area as u32, oid)?;
        roots.insert((65535, 1), (old.0.wrapping_add(1), root));
    }
    for (field, old, items) in additions {
        let mut tree = Tree {
            index: &mut index,
            image: &mut image,
            area: record.area,
            attr: field.id,
            kind: field.kind,
            staged: BTreeMap::new(),
        };
        let mut root = old.1;
        for item in items {
            root = if field.kind == 5 {
                tree.link(root, u32at(&item, 0), oid)?
            } else {
                tree.upsert(root, item)?
            };
        }
        // A directory entry holds a generation, not the cardinality.
        // Multiple values of the same field in one insert advance it once.
        roots.insert((record.area, field.id), (old.0.wrapping_add(1), root));
    }
    if new_presence.is_some() && u32at(&header, 43) != 0 {
        image.release_frame(u32at(&header, 43), b'D')?;
    }
    replace_directory(&mut image, roots)?;
    if let Some(payload) = new_presence {
        let root = image.frame(b'D', &payload)?.0;
        image.bytes[43..47].copy_from_slice(&root.to_le_bytes());
    }
    Ok(Some(image.bytes))
}
