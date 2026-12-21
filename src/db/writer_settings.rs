//! DB4 0x612 registry index publication for the common configuration writer.
use super::*;
use crate::db::mainkey::MainKey;
use std::collections::BTreeSet;

pub(super) fn legacy(
    index: &mut MainKey,
    old: &[u8],
    changes: &[Record],
    deletions: &[(u32, bool)],
    unindexed_titles: &BTreeSet<u32>,
) -> Result<Vec<u8>, String> {
    let (header, mut directory) = index.writer_parts();
    let mut image = Image::for_version(old.to_vec(), 0x612)?;
    if let Some(d)=directory.chunks_exact_mut(10).find(|d|u16at(d,6)==65535 && u16at(d,8)==2) {
        let old_root=u32at(d,2);
        let root=index_delta::registry_words(index,&mut image,old_root,changes,deletions,unindexed_titles)?;
        if root!=old_root {let generation=u16at(d,0).wrapping_add(1);d[..2].copy_from_slice(&generation.to_le_bytes());d[2..6].copy_from_slice(&root.to_le_bytes());}
    }
    let mut main = index.writer_tree(65535, 0, Some(10))?;
    let mut indexes = Vec::new();
    for (area, attr) in [(620,1),(620,3),(621,1),(621,3),(621,4),(621,5)] {
        indexes.push((
            area,
            attr,
            index.writer_tree(area, attr, if attr == 3 { Some(8) } else { None })?,
        ));
    }
    for oid in changes
        .iter()
        .map(|r| r.integer(1024).ok_or("setting OID missing"))
        .chain(deletions.iter().map(|(oid, _)| Ok(*oid)))
    {
        let oid = oid?;
        if let Some(entry) = index.lookup(oid)? {
            let previous = index.record(entry)?;
            let replacement = changes.iter().find(|r| r.integer(1024) == Some(oid));
            for f in previous.fields.iter() {
                if f.id==1 {continue;} // Updated in the title index above.
                // Unchanged name/type fields keep their existing postings.
                // Only removal or replacement of a string requires this check.
                if replacement.is_some_and(|r| {
                    r.fields.iter().any(|next| {
                        next.id == f.id && next.wire_type == f.wire_type && next.value == f.value
                    })
                }) {
                    continue;
                }
                if let Value::String(s) = &f.value {
                    // Registry value/type fields have exact indexes, but are
                    // not full-text fields. Names retain their title postings.
                    if matches!(f.id,4|5) {continue;}
                    // Numeric values may be empty or a list of identifiers.
                    // Separators are not part of full-text number tokens.
                    let words = if f.id == 4
                        && s.iter().all(|b| b.is_ascii_digit() || b".;:".contains(b))
                    {
                        s.split(|b| !b.is_ascii_digit())
                            .filter(|w| !w.is_empty())
                            .collect::<Vec<_>>()
                    } else {
                        vec![s.as_slice()]
                    };
                    for word in words {
                        if index
                            .word_candidates(&text_key(word), false, None)
                            .map_err(|e| {
                                format!("registry OID {oid} field {} full-text check: {e}", f.id)
                            })?
                            .contains(&oid)
                        {
                            return Err("full-text indexed registry setting is unsupported".into());
                        }
                    }
                }
            }
            image.release_frame(entry.block, b'C')?;
        }
        main.items.retain(|k| u32at(k, 0) != oid);
        for (_, attr, tree) in &mut indexes {
            tree.items
                .retain(|k| u32at(k, if *attr == 3 { 4 } else { 0 }) != oid);
        }
        let Some(r) = changes.iter().find(|r| r.integer(1024) == Some(oid)) else {
            continue;
        };
        let (block, crc) = image.frame(b'C', &encode_record(r)?)?;
        let mut key = oid.to_le_bytes().to_vec();
        key.extend(block.to_le_bytes());
        key.extend(crc.to_le_bytes());
        main.items.push(key);
        for (area, attr, tree) in &mut indexes {
            if r.area != *area {continue;}
            if *attr == 3 {
                tree.items.retain(|k| u32at(k, 4) != oid);
                let mut key = r
                    .integer(3)
                    .ok_or("setting parent absent")?
                    .to_le_bytes()
                    .to_vec();
                key.extend(oid.to_le_bytes());
                tree.items.push(key);
            } else {
                tree.items.retain(|k| u32at(k, 0) != oid);
                for f in r.fields.iter().filter(|f|f.id==*attr) {
                    let Value::String(s)=&f.value else {return Err("registry index field type".into())};
                    let mut key = oid.to_le_bytes().to_vec();
                    key.extend(text_key(s));
                    tree.items.push(key);
                }
            }
        }
    }
    main.items.sort_by_key(|k| u32at(k, 0));
    // DB40 6.12 also keeps a flat OID-presence list in the D stream.
    // Native registry queries intersect their index results with this list.
    // Updating MainKey alone makes a new value invisible to kodweb.
    let mut present = if let Some(bytes) = index.writer_presence()? {
        if bytes.len() < 4 {
            return Err("truncated legacy OID list".into());
        }
        let count = u32at(&bytes, 0) as usize;
        if count > (bytes.len() - 4) / 4 {
            return Err("invalid legacy OID list length".into());
        }
        let ids = bytes[4..4 + count * 4]
            .chunks_exact(4)
            .map(|b| u32at(b, 0))
            .collect::<Vec<_>>();
        if ids.windows(2).any(|p| p[0] >= p[1]) {
            return Err("unordered legacy OID list".into());
        }
        ids.into_iter().collect::<std::collections::BTreeSet<_>>()
    } else {
        main.items.iter().map(|k| u32at(k, 0)).collect()
    };
    for record in changes {
        present.insert(record.integer(1024).ok_or("setting OID missing")?);
    }
    for (oid, _) in deletions {
        present.remove(oid);
    }
    let mut presence = (present.len() as u32).to_le_bytes().to_vec();
    for oid in present {
        presence.extend(oid.to_le_bytes());
    }
    presence.resize((presence.len() + 7).div_ceil(128) * 128 - 7, 0);
    let mut trees = vec![(65535, 0, main, false)];
    for (area, attr, mut tree) in indexes {
        if attr == 3 {
            tree.items.sort_by_key(|k| (u32at(k, 0), u32at(k, 4)));
        } else {
            tree.items = sort_field_items(2, tree.items)?.0;
        }
        trees.push((area, attr, tree, attr != 3));
    }
    for (area, attr, tree, variable) in trees {
        for block in tree.blocks {
            image.release_frame(block, b'L')?;
        }
        let root = image.tree(area, attr, &tree.items, variable)?;
        let d = directory
            .chunks_exact_mut(10)
            .find(|d| u16at(d, 6) == area && u16at(d, 8) == attr)
            .ok_or("registry index missing")?;
        let generation = u16at(d, 0).wrapping_add((changes.len() + deletions.len()) as u16);
        d[..2].copy_from_slice(&generation.to_le_bytes());
        d[2..6].copy_from_slice(&root.to_le_bytes());
    }
    image.release_frame(u32at(&header, 15), b'K')?;
    let root = image.frame(b'K', &directory)?.0;
    image.bytes[15..19].copy_from_slice(&root.to_le_bytes());
    let old_presence = u32at(&header, 43);
    if old_presence != 0 {
        image.release_frame(old_presence, b'D')?;
    }
    let root = image.frame(b'D', &presence)?.0;
    image.bytes[43..47].copy_from_slice(&root.to_le_bytes());
    Ok(image.bytes)
}
