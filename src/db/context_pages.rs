//! Demand-driven SQL ordering through native name indexes or pinned date readers.
#[path = "context_dates.rs"]
mod date_pages;
use super::*;
use crate::db::mainkey::name_cursor::NameCursor;
use crate::ks::database::{ObjectCursor, ObjectRows};
use std::{cmp::Reverse, collections::BinaryHeap};

pub(super) struct ObjectPages {
    rows: Vec<u32>,
    streams: Vec<NameCursor>,
    heap: BinaryHeap<Reverse<(Vec<u8>, u32, usize)>>,
    finished: bool,
    error: Option<String>,
}
impl std::fmt::Debug for ObjectPages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjectPages").field("rows", &self.rows.len())
            .field("finished", &self.finished).field("error", &self.error).finish()
    }
}
impl ObjectPages {
    fn new(streams: Vec<NameCursor>) -> Result<Self, String> {
        let mut result = Self {
            rows: Vec::new(),
            streams,
            heap: BinaryHeap::new(),
            finished: false,
            error: None,
        };
        for (i, stream) in result.streams.iter_mut().enumerate() {
            if let Some((key, oid)) = stream.next()? {
                result.heap.push(Reverse((key, oid, i)));
            }
        }
        Ok(result)
    }
    fn fill(&mut self, end: usize) -> Result<(), String> {
        if let Some(error) = &self.error { return Err(error.clone()); }
        let result = self.extend(end);
        if let Err(error) = &result { self.error = Some(error.clone()); }
        result
    }
    fn extend(&mut self, end: usize) -> Result<(), String> {
        while self.rows.len() < end && !self.finished {
            crate::execution::check()?;
            if let Some(Reverse((_, oid, i))) = self.heap.pop() {
                self.rows.push(oid);
                if let Some((key, oid)) = self.streams[i].next()? {
                    self.heap.push(Reverse((key, oid, i)));
                }
            } else {
                let mut missing = self
                    .streams
                    .iter()
                    .flat_map(NameCursor::missing)
                    .collect::<Vec<_>>();
                missing.sort_unstable();
                self.rows.extend(missing);
                self.streams.clear();
                self.finished = true;
            }
        }
        Ok(())
    }
}
impl ObjectRows for ObjectPages {
    fn row(&mut self, position: usize) -> Result<Option<u32>, String> {
        self.fill(position.saturating_add(1))?;
        Ok(self.rows.get(position).copied())
    }
    fn all(&mut self) -> Result<Vec<u32>, String> {
        self.fill(usize::MAX)?;
        Ok(self.rows.clone())
    }
    fn len(&mut self) -> Result<usize, String> {
        self.fill(usize::MAX)?;
        Ok(self.rows.len())
    }
    fn failed(&self) -> bool { self.error.is_some() }
}
impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    pub(super) fn object_cursor_impl(
        &self,
        scope: u32,
        sql: &str,
    ) -> Result<Option<ObjectCursor>, String> {
        use crate::ks::{host::Column, sql::BoundPredicate};
        self.refresh_writes();
        // JOIN and other query shapes keep their existing execution path.
        let Ok(q) = crate::ks::sql::parse(sql) else { return Ok(None); };
        if q.order.len() != 1 { return Ok(None); }
        let schema = self.shared_schema(scope)?;
        let area = schema.area(&q.area).ok_or("object page area missing")?;
        let date_order = area.fields.values().find(|f| f.name == q.order[0].0
            && matches!(f.kind, 1 | 12))
            .filter(|_| q.projection.0.iter().all(|c| matches!(c, Column::Object | Column::Oid | Column::Annotation)))
            .map(|f| (f.id, q.order[0].1));
        let name_order = q.projection.0 == [Column::Object]
            && area.fields.get(&1).is_some_and(|name| name.kind == 2 && q.order == [(name.name.clone(), false)])
            && self
                .mounts(scope)?
                .iter()
                .filter_map(|m| m.schema.areas.get(&area.id))
                .all(|a| {
                    a.fields
                        .get(&1)
                        .is_some_and(|f| f.kind == 2 && f.flags & 1 != 0)
                });
        if (!name_order && date_order.is_none()) || q.predicate.has_context() || q.predicate.has_empty_context() || q.predicate.has_subquery() {
            return Ok(None);
        }
        let key = (scope, sql.to_owned());
        let mut cache = self.object_pages.borrow_mut();
        // A cancelled/failed walk must not poison a later SQL request.
        if cache.get(&key).is_some_and(|c| c.rows.lock().map_or(true, |r| r.failed())) {
            cache.remove(&key);
        }
        if !cache.contains_key(&key) {
            let predicate: BoundPredicate = q.predicate.bind_in(area, Some(&self.root))?;
            let (predicate, _) = self.resolve_sql_links(scope, area, &predicate)?;
            let mut candidates = Vec::new();
            let mut by_mount = Vec::new();
            for mount in self.mounts(scope)? {
                let ids = match self
                    .engine
                    .indexed_volume(&mount.key, area.id, &predicate)?
                {
                    Some(ids) => ids,
                    None => self
                        .extra
                        .indexed_volume(&mount.key, area.id, &predicate)?
                        .unwrap_or_default(),
                };
                candidates.extend_from_slice(&ids);
                by_mount.push(ids);
            }
            candidates.sort_unstable();
            candidates.dedup();
            let mut estimated = 0;
            let mut streams = Vec::new();
            let mut dates = date_order.map(|(attr, desc)| date_pages::DatePages::new(area.id, attr, desc));
            for (mount, hits) in self.mounts(scope)?.iter().zip(by_mount).rev() {
                if candidates.is_empty() {
                    break;
                }
                let entries = match self.engine.lookup_entries(&mount.key, &candidates)? {
                    Some(e) => e,
                    None => self
                        .extra
                        .lookup_entries(&mount.key, &candidates)?
                        .ok_or("object page mount missing")?,
                };
                let mut matched = Vec::new();
                let mut h = 0;
                for entry in &entries {
                    while h < hits.len() && hits[h] < entry.oid {
                        h += 1;
                    }
                    if entry.block != u32::MAX && hits.get(h) == Some(&entry.oid) {
                        matched.push(entry.oid);
                    }
                }
                let mut e = 0;
                candidates.retain(|oid| {
                    while e < entries.len() && entries[e].oid < *oid {
                        e += 1;
                    }
                    entries.get(e).is_none_or(|entry| entry.oid != *oid)
                });
                estimated += matched.len();
                if !matched.is_empty() {
                    let tree = super::super::mainkey::MainKey::open(&super::super::script_volume_path(
                            &self.root, &mount.key,
                        ))?;
                    if let Some(dates) = &mut dates {
                        dates.add(tree, matched);
                    } else {
                        streams.push(NameCursor::new(tree, area.id, matched)?);
                    }
                }
            }
            // Bound live cursors/identity arrays, not the number of SQL results.
            // Filter changes discard the previous page cache for this scope.
            cache.retain(|(s, _), _| *s != scope);
            let rows: std::sync::Arc<std::sync::Mutex<dyn ObjectRows>> = if let Some(dates) = dates {
                std::sync::Arc::new(std::sync::Mutex::new(dates))
            } else {
                std::sync::Arc::new(std::sync::Mutex::new(ObjectPages::new(streams)?))
            };
            cache.insert(key.clone(), ObjectCursor {
                area: area.id,
                estimated,
                rows,
            });
        }
        Ok(cache.get(&key).cloned())
    }
}
