//! Title-only and executable-source postings. Other full-text writes remain guarded.

use super::*;
use crate::db::{
    mainkey::{word_index, MainKey},
    schema::Schema,
};
use std::collections::BTreeSet;
#[path = "writer_ks_words.rs"]
mod ks_words;

/// Enforce identity uniqueness on the same image that is about to be
/// published. A lookup in a request handler can race another registration.
/// Unchanged legacy logins may still have their rights or flags edited.
pub(super) fn check_logins(
    changes: &[Record],
    deletions: &[(u32, bool)],
    base: &std::sync::Arc<Vec<u8>>,
) -> Result<(), String> {
    if !changes.iter().any(|r| r.area == 1200) {
        return Ok(());
    }
    let mut index = MainKey::from_image(base.clone())?;
    let schema = super::cascade::read_schema(&mut index)?;
    if !schema.areas.get(&1200).and_then(|a| a.fields.get(&1))
        .is_some_and(|f| f.kind == 2 && f.name.eq_ignore_ascii_case("UserID")) {
        return Ok(());
    }
    let mut logins = std::collections::BTreeMap::new();
    let mut replaced = deletions.iter().map(|d| d.0).collect::<BTreeSet<_>>();
    let normal = |v: &[u8]| crate::db::decode(v).to_uppercase();
    let conflict = "Пользователь с таким логином уже зарегистрирован";
    for record in changes.iter().filter(|r| r.area == 1200) {
        let oid = record.integer(1024).ok_or("Missing user ID")?;
        let login = record.string(1).map(normal).unwrap_or_default();
        if let Some(entry) = index.lookup(oid)? {
            let old = index.record(entry)?;
            if old.area == 1200 && old.string(1).map(normal).unwrap_or_default() == login {
                continue;
            }
        }
        replaced.insert(oid);
        if login.trim().is_empty() || logins.insert(login, oid).is_some() {
            return Err(conflict.into());
        }
    }
    if !logins.is_empty() && index.text_candidates(1200, 1, |key| logins.contains_key(&normal(key)))?
        .iter().any(|id| !replaced.contains(id)) {
        return Err(conflict.into());
    }
    Ok(())
}

// Native string indexing uses field 1 as a title (weight 0x600). The hard
// boundaries differ from punctuation: all contiguous punctuation-separated
// combinations are indexed, except title words containing digits, /, \ or -.
use crate::db::word_tokens::punctuation;
pub(super) fn words(bytes: &[u8]) -> BTreeSet<Vec<u8>> {
    let mut out = BTreeSet::new();
    let cleaned = bytes
        .iter()
        .copied()
        .filter(|b| !matches!(b, 0 | 1 | 4 | 5))
        .collect::<Vec<_>>();
    for token in cleaned.split(|b| b"_\t\n\r \x07\xa0".contains(b)) {
        let token = &token[..token.len().min(31)];
        let token = text_key(token);
        let bounds = std::iter::once(-1isize)
            .chain(
                token
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| punctuation(**b))
                    .map(|(n, _)| n as isize),
            )
            .chain(std::iter::once(token.len() as isize))
            .collect::<Vec<_>>();
        for end in 1..bounds.len() {
            for start in 0..end {
                let word = &token[(bounds[start] + 1) as usize..bounds[end] as usize];
                if word.len() < 2
                    || punctuation(word[0])
                    || punctuation(*word.last().unwrap())
                    || word
                        .iter()
                        .any(|b| b.is_ascii_digit() || b"/\\-".contains(b))
                {
                    continue;
                }
                out.insert(word.to_vec());
            }
        }
    }
    out
}
pub(super) fn title(record: &Record, schema: &Schema) -> Result<BTreeSet<Vec<u8>>, String> {
    let area = schema
        .areas
        .get(&record.area)
        .ok_or("UserBase area missing")?;
    // Executable text is indexed by the native writer independently of flag 32.
    // Arbitrary document schemas and indexed scalar fields remain excluded.
    let scalar_user = area.name == "Пользователи"
        && area.fields.values().any(|f| f.kind == 2 && f.name == "Пароль")
        && record.fields.iter().all(|f| matches!(f.wire_type, 1 | 2 | 3 | 5 | 12 | 13));
    let executable = super::kod::executable(record.area);
    // Binary attachments contribute title words even when the title has
    // only the ordinary index flag. Never tokenize the binary payload or
    // accept this profile for records with their own text/keyword fields.
    let attachment = area.fields.values().any(|f| f.kind == 14)
        && !area.fields.values().any(|f| f.kind == 4)
        && record.fields.iter().all(|f| matches!(f.wire_type, 1 | 2 | 3 | 5 | 12 | 13 | 14));
    if !(scalar_user || executable || attachment)
        || !area
            .fields
            .get(&1)
            .is_some_and(|f| f.kind == 2 && (executable || matches!(f.name.as_str(), "UserID" | "Наименование")))
        || area.fields.values().any(|f| f.id != 1 && f.flags & 32 != 0 && !(executable && f.kind == 4))
    {
        return Err(
            "DB40 global word index write requires a supported title-only schema".into(),
        );
    }
    Ok(record
        .fields
        .iter()
        .filter(|f| f.id == 1 && f.wire_type == 2)
        .filter_map(|f| {
            if let Value::String(s) = &f.value {
                Some(s)
            } else {
                None
            }
        })
        .flat_map(|s| words(s))
        .collect())
}
pub(super) fn profile(record: &Record, schema: &Schema) -> Result<BTreeMap<Vec<u8>, u32>, String> {
    let title = title(record, schema)?;
    Ok(if super::kod::executable(record.area) { ks_words::profile(record) }
        else { title.into_iter().map(|w| (w, 0x600)).collect() })
}
fn legacy_title(record: &Record, schema: &Schema) -> Result<BTreeSet<Vec<u8>>, String> {
    // The 6.12 image writer has only been verified against scalar UserBase.
    if super::kod::executable(record.area)
        || schema.areas.get(&record.area).is_some_and(|a| a.fields.values().any(|f| f.kind == 14))
    {
        return Err("Only scalar user title writes are verified for DB40 6.12".into());
    }
    title(record, schema)
}
fn number(out: &mut Vec<u8>, mut n: u32) {
    let mut buf = [0u8; 5];
    let mut at = 4;
    buf[at] = (n & 127) as u8;
    while n >= 128 {
        n >>= 7;
        at -= 1;
        buf[at] = (n as u8 & 127) | 128;
    }
    out.extend_from_slice(&buf[at..]);
}
fn encode(word: &[u8], postings: &[(u32, u32)]) -> Vec<u8> {
    let uniform = postings.iter().all(|(_, weight)| *weight == 255);
    let mut out = vec![word.len() as u8 | if uniform { 128 } else { 0 }];
    out.extend(word);
    out.extend(postings[0].0.to_le_bytes());
    out.push(postings.len() as u8);
    for pair in postings.windows(2) {
        number(&mut out, pair[1].0 - pair[0].0);
    }
    if !uniform {
        for (_, weight) in postings {
            number(&mut out, *weight);
        }
    }
    out
}
pub(super) fn encoded_entries(word: &[u8], postings: &[(u32, u32)]) -> Vec<Vec<u8>> {
    // Kodweb's word-key workspace is 256 bytes. A count-only
    // split can produce keys over 700 bytes: readable, but unsafe for native
    // updates. Bound the encoded bytes as well, leaving room for native edits.
    fn number_len(n: u32) -> usize {
        ((32 - n.leading_zeros()).max(1) as usize).div_ceil(7)
    }
    let mut out = Vec::new();
    let mut start = 0;
    while start < postings.len() {
        let mut end = start;
        let mut deltas = 0;
        let mut weights = 0;
        let mut uniform = true;
        while end < postings.len() && end - start < 250 {
            let next_deltas = deltas + if end == start { 0 }
                else { number_len(postings[end].0 - postings[end - 1].0) };
            let next_weights = weights + number_len(postings[end].1);
            let next_uniform = uniform && postings[end].1 == 255;
            let bytes = word.len() + 6 + next_deltas
                + if next_uniform { 0 } else { next_weights };
            if bytes > 250 { break; }
            deltas = next_deltas;
            weights = next_weights;
            uniform = next_uniform;
            end += 1;
        }
        // A single posting has at most 43 bytes, even with a 32-byte word.
        debug_assert!(end > start);
        out.push(encode(word, &postings[start..end]));
        start = end;
    }
    out
}
pub(super) fn update(
    index: &mut MainKey,
    image: &mut Image,
    roots: &mut BTreeMap<(u16, u16), (u16, u32)>,
    schema: &Schema,
    before: &BTreeMap<u32, Record>,
    after: &BTreeMap<u32, Record>,
    affected: &BTreeSet<u32>,
) -> Result<(), String> {
    let old = before
        .iter()
        .map(|(&id, r)| Ok((id, profile(r, schema)?)))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    let new = after
        .iter()
        .map(|(&id, r)| Ok((id, profile(r, schema)?)))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    // Password, name and group changes do not alter login postings.
    if old == new && !after.values().any(|r| super::kod::executable(r.area)) {
        return Ok(());
    }
    let tree = index.writer_tree(65535, 2, None)?;
    let mut entries = BTreeMap::<Vec<u8>, BTreeMap<u32, u32>>::new();
    let mut observed = BTreeMap::<u32, BTreeMap<Vec<u8>, u32>>::new();
    let mut previous = None;
    for item in &tree.items {
        let (word, first) = word_index::key(item)?;
        if previous
            .as_ref()
            .is_some_and(|key| key >= &(word.to_vec(), first))
        {
            return Err("unordered UserBase word index".into());
        }
        previous = Some((word.to_vec(), first));
        let postings = entries.entry(word.to_vec()).or_default();
        for (oid, weight) in word_index::postings(item)? {
            if affected.contains(&oid) {
                observed.entry(oid).or_default().insert(word.to_vec(), weight);
            }
            if postings.insert(oid, weight).is_some() {
                return Err("overlapping UserBase word postings".into());
            }
        }
    }
    for &oid in affected {
        let observed = observed.remove(&oid).unwrap_or_default();
        if old.get(&oid).cloned().unwrap_or_default() != observed {
            // Old short S nodes could lose postings when subsequently edited
            // by kodweb. Repair missing postings when every surviving word
            // still has its expected weight. Do not accept foreign words or
            // unexplained weights as a matching source profile.
            let missing_only = before.get(&oid).is_some_and(|r| super::kod::executable(r.area))
                && observed.iter().all(|(word, weight)| old.get(&oid).and_then(|p| p.get(word)) == Some(weight));
            // Earlier Codex-AIs imports indexed only the title, including
            // title words which also occur in the body or stop-word table.
            let prior_title_only = before.get(&oid).filter(|r| super::kod::executable(r.area))
                .map(|r| title(r, schema).map(|words| words.into_iter().map(|w| (w, 0x600)).collect::<BTreeMap<_, _>>()))
                .transpose()?;
            // Recognize the exact older Unicode-to-CP1251 profile, not an
            // arbitrary mismatch. Replacement below removes all postings of
            // this OID and installs the native single-byte profile.
            let prior_unicode = !missing_only && prior_title_only.as_ref() != Some(&observed)
                && before.get(&oid).filter(|r| super::kod::executable(r.area))
                    .is_some_and(|r| ks_words::legacy_unicode_profile(r) == observed);
            if !missing_only && prior_title_only.as_ref() != Some(&observed) && !prior_unicode {
                return Err(format!("DB40 word index differs from the record profile (OID {oid})"));
            }
        }
    }
    // An imported binary object may have no indexable title words.
    // Keep checking the old profile, but do not rewrite an unchanged
    // dictionary or count this as a word-index edit.
    let changes = affected.iter().filter(|id| {
        old.get(id).is_some_and(|w| !w.is_empty()) || new.get(id).is_some_and(|w| !w.is_empty())
    }).count();
    if changes == 0 {
        return Ok(());
    }
    for postings in entries.values_mut() {
        postings.retain(|oid, _| !affected.contains(oid));
    }
    for (oid, words) in new {
        for (word, weight) in words {
            entries.entry(word).or_default().insert(oid, weight);
        }
    }
    let mut items = Vec::new();
    for (word, postings) in entries {
        let postings = postings.into_iter().collect::<Vec<_>>();
        items.extend(encoded_entries(&word, &postings));
    }
    for block in tree.blocks {
        image.release_frame(block, b'L')?;
    }
    let generation = roots
        .get(&(65535, 2))
        .map_or(0, |r| r.0)
        .wrapping_add(changes as u16);
    roots.insert(
        (65535, 2),
        (generation, image.tree(65535, 2, &items, true)?),
    );
    Ok(())
}

/// UserBase uses DB40 6.12: fixed link keys, no area-membership tree, and a
/// flat OID-presence stream. Keep its version and all unrelated streams intact.
pub(super) fn legacy_candidate(
    path: &Path,
    changes: &[Record],
    deletions: &[(u32, bool)],
    base: std::sync::Arc<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    check_volume_budget(path)?;
    let schema = Schema::read(path)?;
    let mut index = MainKey::from_image(base.clone())?;
    let (header, directory) = index.writer_parts();
    let mut roots = BTreeMap::new();
    for d in directory.chunks_exact(10) {
        if roots
            .insert((u16at(d, 6), u16at(d, 8)), (u16at(d, 0), u32at(d, 2)))
            .is_some()
        {
            return Err("duplicate UserBase index".into());
        }
    }
    let mut affected = BTreeSet::new();
    let mut after = BTreeMap::new();
    for record in changes {
        legacy_title(record, &schema)?;
        let oid = record
            .integer(1024)
            .filter(|id| *id != 0)
            .ok_or("UserBase OID missing")?;
        if !affected.insert(oid) {
            return Err("duplicate UserBase change".into());
        }
        after.insert(oid, record.clone());
    }
    for &(oid, _) in deletions {
        if oid == 0 || !affected.insert(oid) {
            return Err("invalid UserBase deletion".into());
        }
    }
    let mut before = BTreeMap::new();
    for &oid in &affected {
        if let Some(entry) = index.lookup(oid)? {
            let record = index.record(entry)?;
            legacy_title(&record, &schema)?;
            if after.get(&oid).is_some_and(|r| r.area != record.area) {
                return Err("UserBase cannot change object area".into());
            }
            before.insert(oid, record);
        }
    }
    let mut image = Image::for_version(base.as_ref().clone(), 0x612)?;
    update(
        &mut index, &mut image, &mut roots, &schema, &before, &after, &affected,
    )?;
    let mut fields = BTreeSet::new();
    for &oid in &affected {
        let old = before.get(&oid);
        let new = after.get(&oid);
        let Some(record) = old.or(new) else {
            continue;
        };
        for f in schema.areas[&record.area]
            .fields
            .values()
            .filter(|f| f.flags & 1 != 0)
        {
            let values = |r: Option<&Record>| {
                r.map(|r| {
                    r.fields
                        .iter()
                        .filter(|v| v.id == f.id)
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
            };
            if values(old) != values(new) {
                fields.insert((record.area, f.id));
            }
        }
    }
    for (area, attr) in fields {
        let field = &schema.areas[&area].fields[&attr];
        let size = match field.kind {
            1 | 5 => Some(8),
            2 | 3 => None,
            _ => return Err("unsupported legacy UserBase field index".into()),
        };
        let tree = index.writer_tree(area, attr, size)?;
        let offset = if matches!(field.kind, 2 | 3) { 0 } else { 4 };
        if tree.items.iter().any(|item| item.len() < offset + 4) {
            return Err("truncated legacy UserBase field index key".into());
        }
        let mut items = tree
            .items
            .into_iter()
            .filter(|item| !affected.contains(&u32at(item, offset)))
            .collect::<Vec<_>>();
        if field.kind == 5 {
            for (&oid, record) in &after {
                if record.area != area {
                    continue;
                }
                for f in record
                    .fields
                    .iter()
                    .filter(|f| f.id == attr && f.wire_type == 5)
                {
                    let Value::Integer(value) = f.value else {
                        return Err("invalid UserBase link".into());
                    };
                    let mut key = value.to_le_bytes().to_vec();
                    key.extend(oid.to_le_bytes());
                    items.push(key);
                }
            }
            items.sort_by_key(|item| (u32at(item, 0), u32at(item, 4)));
            items.dedup();
        } else {
            items.extend(field_items(&after, area, field)?.0);
            items = sort_field_items(field.kind, items)?.0;
        }
        for block in tree.blocks {
            image.release_frame(block, b'L')?;
        }
        let generation = roots
            .get(&(area, attr))
            .map_or(0, |r| r.0)
            .wrapping_add(affected.len() as u16);
        roots.insert(
            (area, attr),
            (generation, image.tree(area, attr, &items, size.is_none())?),
        );
    }
    let tree = index.writer_tree(65535, 0, Some(10))?;
    let mut main = BTreeMap::new();
    for item in tree.items {
        let oid = u32at(&item, 0);
        if affected.contains(&oid) {
            if u32at(&item, 4) != u32::MAX {
                image.release_frame(u32at(&item, 4), b'C')?;
            }
        } else {
            main.insert(oid, item);
        }
    }
    for (&oid, record) in &after {
        let (block, crc) = image.frame(b'C', &encode_record(record)?)?;
        let mut item = oid.to_le_bytes().to_vec();
        item.extend(block.to_le_bytes());
        item.extend(crc.to_le_bytes());
        main.insert(oid, item);
    }
    for &(oid, hole) in deletions {
        if hole {
            let mut item = oid.to_le_bytes().to_vec();
            item.extend(u32::MAX.to_le_bytes());
            item.extend(0u16.to_le_bytes());
            main.insert(oid, item);
        }
    }
    for block in tree.blocks {
        image.release_frame(block, b'L')?;
    }
    let generation = roots
        .get(&(65535, 0))
        .ok_or("UserBase MainKey missing")?
        .0
        .wrapping_add(affected.len() as u16);
    roots.insert(
        (65535, 0),
        (
            generation,
            image.tree(65535, 0, &main.into_values().collect::<Vec<_>>(), false)?,
        ),
    );
    let bytes = index
        .writer_presence()?
        .ok_or("UserBase presence stream missing")?;
    if bytes.len() < 4 || u32at(&bytes, 0) as usize > (bytes.len() - 4) / 4 {
        return Err("invalid UserBase presence stream".into());
    }
    let ids = bytes[4..4 + u32at(&bytes, 0) as usize * 4]
        .chunks_exact(4)
        .map(|b| u32at(b, 0))
        .collect::<Vec<_>>();
    if ids.windows(2).any(|p| p[0] >= p[1]) {
        return Err("unordered UserBase presence stream".into());
    }
    let mut ids = ids.into_iter().collect::<BTreeSet<_>>();
    ids.extend(after.keys().copied());
    for (oid, _) in deletions {
        ids.remove(oid);
    }
    let mut presence = (ids.len() as u32).to_le_bytes().to_vec();
    for oid in ids {
        presence.extend(oid.to_le_bytes());
    }
    presence.resize((presence.len() + 7).div_ceil(128) * 128 - 7, 0);
    image.release_frame(u32at(&header, 43), b'D')?;
    let block = image.frame(b'D', &presence)?.0;
    image.bytes[43..47].copy_from_slice(&block.to_le_bytes());
    let mut directory = Vec::new();
    for ((area, attr), (generation, block)) in roots {
        directory.extend(generation.to_le_bytes());
        directory.extend(block.to_le_bytes());
        directory.extend(area.to_le_bytes());
        directory.extend(attr.to_le_bytes());
    }
    image.release_frame(u32at(&header, 15), b'K')?;
    let block = image.frame(b'K', &directory)?.0;
    image.bytes[15..19].copy_from_slice(&block.to_le_bytes());
    Ok(image.bytes)
}
