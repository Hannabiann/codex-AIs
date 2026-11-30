//! Request-local reverse links. No document bodies, recursion or per-node SQL.
use super::*;
use std::collections::{HashMap, HashSet};

// Sort order equals the stock SELECT OBJECT order within an area/field.
type Edge = (u16, u32, u32); // attribute, referenced OID, referring OID
#[derive(Clone, Copy)]
struct Link {
    source: u16,
    attr: u16,
    target: u16,
}
struct Frame {
    oid: u32,
    area: u16,
    descriptor: usize,
    at: usize,
    end: usize,
    source: u16,
    indexed: std::vec::IntoIter<u32>,
}
impl Frame {
    fn new(oid: u32, area: u16) -> Self {
        Self {
            oid,
            area,
            descriptor: 0,
            at: 0,
            end: 0,
            source: 0,
            indexed: Vec::new().into_iter(),
        }
    }
}

fn closure(
    root: (u32, u16),
    descriptors: &[Link],
    cascade: bool,
    all: bool,
    mut load: impl FnMut(u16) -> Result<Vec<Edge>, String>,
    mut lookup: impl FnMut(u16, u16, u32) -> Result<Option<Vec<u32>>, String>,
) -> Result<Vec<u32>, String> {
    let mut indexes: HashMap<u16, Vec<Edge>> = HashMap::new();
    let mut selectors: HashMap<u16, Vec<Link>> = HashMap::new();
    let mut visited = HashSet::from([root.0]);
    let mut result = vec![root.0];
    let mut stack = vec![Frame::new(root.0, root.1)];
    while let Some(frame) = stack.last_mut() {
        crate::execution::check()?;
        let selected = selectors
            .entry(if all { 0 } else { frame.area })
            .or_insert_with(|| {
                descriptors
                    .iter()
                    .copied()
                    .filter(|l| all || l.target == frame.area)
                    .collect()
            });
        if frame.at == frame.end && frame.indexed.len() == 0 {
            let Some(link) = selected.get(frame.descriptor) else {
                stack.pop();
                continue;
            };
            frame.descriptor += 1;
            frame.source = link.source;
            if let Some(ids) = lookup(link.source, link.attr, frame.oid)? {
                frame.indexed = ids.into_iter();
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = indexes.entry(link.source) {
                let mut edges = load(link.source)?;
                edges.sort_unstable();
                edges.dedup();
                slot.insert(edges);
            }
            let edges = &indexes[&link.source];
            let key = (link.attr, frame.oid);
            frame.source = link.source;
            frame.at = edges.partition_point(|&(attr, target, _)| (attr, target) < key);
            frame.end = edges.partition_point(|&(attr, target, _)| (attr, target) <= key);
            continue;
        }
        let source = frame.source;
        let oid = if let Some(id) = frame.indexed.next() {
            id
        } else {
            let id = indexes[&source][frame.at].2;
            frame.at += 1;
            id
        };
        if visited.insert(oid) {
            result.push(oid);
            if result.len() % 16384 == 0 && std::env::var_os("KODEKS_PROFILE").is_some() {
                eprintln!(
                    "Deletion preview graph: objects={}, depth={}",
                    result.len(),
                    stack.len()
                );
            }
            if cascade {
                stack.push(Frame::new(oid, source));
            }
        }
    }
    if std::env::var_os("KODEKS_PROFILE").is_some() {
        let mut hash = crc32fast::Hasher::new();
        for id in &result {
            hash.update(&id.to_le_bytes());
        }
        eprintln!(
            "Deletion preview complete: objects={}, ordered_crc32={:08x}",
            result.len(),
            hash.finalize()
        );
    }
    Ok(result)
}

impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    pub(super) fn preview_closure(
        &self,
        scope: u32,
        oid: u32,
        cascade: bool,
        all: bool,
    ) -> Result<Vec<u32>, String> {
        let root = self
            .metadata(scope, oid)?
            .ok_or("Preview object is absent")?;
        let schema = self.shared_schema(scope)?;
        let mut descriptors = Vec::new();
        for area in schema.areas.values() {
            // SQL binds names, not descriptor IDs. Preserve that distinction.
            let source = schema.area(&area.name).unwrap();
            for field in area.fields.values().filter(|f| f.kind == 5) {
                let bound = source
                    .fields
                    .values()
                    .find(|f| f.name == field.name)
                    .ok_or("Preview link name cannot be resolved")?;
                if bound.kind != 5 {
                    return Err("Preview link name resolves to a non-link field".into());
                }
                descriptors.push(Link {
                    source: source.id,
                    attr: bound.id,
                    target: field.reference,
                });
            }
        }
        // Index only unindexed fields in the individual volume that owns
        // them. A merged schema can contain fields absent from old volumes.
        // Reuse the ordinary SQL overlay/tombstone resolution after each probe.
        let mut unindexed: HashMap<(u32, u16), Vec<Edge>> = HashMap::new();
        let mut fields: HashMap<(u16, u16), (usize, Option<Vec<(u32, u32)>>)> = HashMap::new();
        let mut winners: HashMap<u16, HashMap<u32, u32>> = HashMap::new();
        let mounts = self.mounts(scope)?;
        let reader = |mount: &Mount| -> Result<&Db4Engine, String> {
            Ok(if self.engine.volume_id(&mount.key)?.is_some() {
                &*self.engine
            } else {
                &self.extra
            })
        };
        let mut unindexed_pairs = |mount: &Mount,
                                   area: u16,
                                   attr: u16,
                                   target: Option<u32>|
         -> Result<Vec<(u32, u32)>, String> {
            let engine = reader(mount)?;
            let local = &mount.schema.areas[&area];
            if let std::collections::hash_map::Entry::Vacant(slot) =
                unindexed.entry((mount.volume.id, area))
            {
                let started = std::time::Instant::now();
                let ids = engine
                    .indexed_volume(&mount.key, area, &crate::ks::sql::BoundPredicate::All)?
                    .ok_or("Preview volume is absent")?;
                let attrs: HashSet<_> = local
                    .fields
                    .values()
                    .filter(|f| f.kind == 5 && f.flags & 1 == 0)
                    .map(|f| f.id)
                    .collect();
                let mut edges = Vec::new();
                engine
                    .visit_links(&mount.key, &ids, &mut |id, record| {
                        if let Some((actual, links)) = record {
                            if actual != area {
                                return Err("Preview reverse link area mismatch".into());
                            }
                            edges.extend(
                                links
                                    .into_iter()
                                    .filter(|(a, _)| attrs.contains(a))
                                    .map(|(a, t)| (a, t, id)),
                            );
                        }
                        Ok(())
                    })?
                    .ok_or("Preview volume is absent")?;
                edges.sort_unstable();
                edges.dedup();
                if std::env::var_os("KODEKS_PROFILE").is_some() {
                    eprintln!("Deletion preview index: volume={}, area={area}, records={}, links={}, ms={}", mount.key, ids.len(), edges.len(), started.elapsed().as_millis());
                }
                slot.insert(edges);
            }
            let edges = &unindexed[&(mount.volume.id, area)];
            let lo = target.unwrap_or(0);
            let hi = target.unwrap_or(u32::MAX);
            let first = edges.partition_point(|&(a, t, _)| (a, t) < (attr, lo));
            let last = edges.partition_point(|&(a, t, _)| (a, t) <= (attr, hi));
            Ok(edges[first..last]
                .iter()
                .map(|&(_, t, id)| (t, id))
                .collect())
        };
        closure(
            (oid, root.area),
            &descriptors,
            cascade,
            all,
            |_| Err("Preview unexpectedly requested a merged scalar scan".into()),
            |area, attribute, oid| {
                let cache = fields.entry((area, attribute)).or_default();
                cache.0 += 1;
                if cache.0 == 32 {
                    let mut pairs = Vec::new();
                    let mut complete = true;
                    if let std::collections::hash_map::Entry::Vacant(slot) = winners.entry(area) {
                        let mut owners = HashMap::new();
                        self.merge_indexed_query_visit(
                            scope,
                            area,
                            None,
                            |m| {
                                Ok(reader(m)?
                                    .indexed_volume(
                                        &m.key,
                                        area,
                                        &crate::ks::sql::BoundPredicate::All,
                                    )?
                                    .unwrap_or_default())
                            },
                            |id, volume| {
                                owners.insert(id, volume);
                            },
                        )?;
                        slot.insert(owners);
                    }
                    let owners = &winners[&area];
                    for mount in mounts {
                        let Some(field) = mount
                            .schema
                            .areas
                            .get(&area)
                            .and_then(|a| a.fields.get(&attribute))
                        else {
                            continue;
                        };
                        let items = if field.flags & 1 != 0 {
                            let engine = reader(mount)?;
                            let v = engine
                                .volume_id(&mount.key)?
                                .ok_or("Preview volume is absent")?;
                            let Some(items) =
                                engine.with_reader(v, |tree| tree.link_pairs(area, attribute))?
                            else {
                                complete = false;
                                break;
                            };
                            items
                        } else {
                            unindexed_pairs(mount, area, attribute, None)?
                        };
                        pairs.extend(
                            items
                                .into_iter()
                                .filter(|&(_, id)| owners.get(&id) == Some(&mount.volume.id)),
                        );
                    }
                    if complete {
                        pairs.sort_unstable();
                        pairs.dedup();
                        cache.1 = Some(pairs);
                    }
                }
                if let Some(pairs) = &cache.1 {
                    let first = pairs.partition_point(|p| p.0 < oid);
                    let last = pairs.partition_point(|p| p.0 <= oid);
                    return Ok(Some(pairs[first..last].iter().map(|p| p.1).collect()));
                }
                self.merge_indexed_query(scope, area, None, |mount| {
                    let Some(field) = mount
                        .schema
                        .areas
                        .get(&area)
                        .and_then(|a| a.fields.get(&attribute))
                    else {
                        return Ok(Vec::new());
                    };
                    if field.flags & 1 != 0 {
                        Ok(reader(mount)?
                            .indexed_volume(
                                &mount.key,
                                area,
                                &crate::ks::sql::BoundPredicate::Link { attribute, oid },
                            )?
                            .unwrap_or_default())
                    } else {
                        Ok(unindexed_pairs(mount, area, attribute, Some(oid))?
                            .into_iter()
                            .map(|p| p.1)
                            .collect())
                    }
                })
                .map(Some)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn traversal_preserves_field_order_cycles_duplicates_and_direct_links() {
        let links = [
            Link {
                source: 2,
                attr: 5,
                target: 1,
            },
            Link {
                source: 2,
                attr: 6,
                target: 1,
            },
            Link {
                source: 1,
                attr: 7,
                target: 2,
            },
        ];
        let run = |cascade, all| {
            closure(
                (10, 1),
                &links,
                cascade,
                all,
                |area| {
                    Ok(if area == 2 {
                        vec![
                            (6, 10, 21),
                            (5, 10, 22),
                            (5, 10, 20),
                            (5, 10, 20),
                            (5, 11, 23),
                            (5, 20, 24),
                        ]
                    } else {
                        vec![(7, 20, 11), (7, 22, 10)]
                    })
                },
                |_, _, _| Ok(None),
            )
            .unwrap()
        };
        assert_eq!(run(false, false), vec![10, 20, 22, 21]);
        assert_eq!(run(true, false), vec![10, 20, 11, 23, 22, 21]);
        assert_eq!(run(true, true), vec![10, 20, 24, 11, 23, 22, 21]);
    }
    #[test]
    fn deep_preview_uses_heap_frames_and_loads_each_area_once() {
        let mut loads = 0;
        let result = closure(
            (1, 1),
            &[Link {
                source: 1,
                attr: 2,
                target: 1,
            }],
            true,
            false,
            |_| {
                loads += 1;
                Ok((1..100_000).map(|id| (2, id, id + 1)).collect())
            },
            |_, _, _| Ok(None),
        )
        .unwrap();
        assert_eq!(loads, 1);
        assert_eq!(result, (1..=100_000).collect::<Vec<_>>());
    }
    #[test]
    fn indexed_edges_interleave_with_scanned_fields_without_changing_order() {
        let descriptors = [
            Link {
                source: 1,
                attr: 2,
                target: 1,
            },
            Link {
                source: 1,
                attr: 3,
                target: 1,
            },
        ];
        let edges = vec![
            (2, 1, 2),
            (2, 1, 4),
            (2, 2, 5),
            (3, 1, 3),
            (3, 2, 1),
            (3, 4, 5),
        ];
        let plain = closure(
            (1, 1),
            &descriptors,
            true,
            false,
            |_| Ok(edges.clone()),
            |_, _, _| Ok(None),
        )
        .unwrap();
        let mixed = closure(
            (1, 1),
            &descriptors,
            true,
            false,
            |_| Ok(edges.iter().copied().filter(|e| e.0 == 3).collect()),
            |_, attr, oid| {
                Ok((attr == 2).then(|| {
                    edges
                        .iter()
                        .filter(|e| e.0 == attr && e.1 == oid)
                        .map(|e| e.2)
                        .collect()
                }))
            },
        )
        .unwrap();
        assert_eq!(plain, vec![1, 2, 5, 4, 3]);
        assert_eq!(mixed, plain);
    }
}
