//! Native section membership uses historical index entries. Ordinary links,
//! Document reads, and IS NULL use the winning whole record.
use super::*;
use crate::ks::sql::BoundPredicate as P;
use std::{collections::BTreeSet, sync::Arc};

type Key = (u32, u16, String);
#[derive(Default)]
pub(super) struct LinkCache {
    entries: BTreeMap<Key, Arc<Vec<u32>>>,
    ids: usize,
}
impl LinkCache {
    pub(super) fn remove_scope(&mut self, scope: u32) {
        self.entries.retain(|(s, _, _), _| *s != scope);
        self.ids = self.entries.values().map(|v| v.len()).sum();
    }
    fn insert(&mut self, key: Key, ids: Arc<Vec<u32>>) {
        // This is an admission budget, not a query-result limit. The existing
        // query cache also owns final SQL results; keep this auxiliary view small.
        if self.entries.len() < 512 && self.ids + ids.len() <= 2_000_000 {
            self.ids += ids.len();
            self.entries.insert(key, ids);
        }
    }
}
impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    pub(super) fn resolve_sql_links(
        &self, scope: u32, area: &super::super::schema::Area, predicate: &P,
    ) -> Result<(P, bool), String> {
        match predicate {
            P::And(a, b) | P::Or(a, b) => {
                let (a, aa) = self.resolve_sql_links(scope, area, a)?;
                let (b, bb) = self.resolve_sql_links(scope, area, b)?;
                Ok((if matches!(predicate, P::And(..)) { P::And(Box::new(a), Box::new(b)) }
                    else { P::Or(Box::new(a), Box::new(b)) }, aa || bb))
            }
            // Native NOT/NOT IN are record predicates; double negation restores
            // the positive index path. Do not complement the historical set.
            P::Not(inner) => match inner.as_ref() {
                P::Not(positive) => self.resolve_sql_links(scope, area, positive),
                _ => Ok((predicate.clone(), false)),
            },
            P::Link { attribute, .. } | P::Set { attribute: Some(attribute), .. }
                // DB4's standard section field is attribute 2 referencing area
                // 5. This is schema metadata, not a court/OID or form-name test.
                // Other link fields mask older copies even when now empty.
                if *attribute == 2 && area.fields.get(attribute)
                    .is_some_and(|f| f.kind == 5 && f.reference == 5 && f.flags & 1 != 0) => {
                let ids = self.sql_link_ids(scope, area.id, *attribute, predicate)?;
                Ok((P::Set { attribute: None, ids }, true))
            }
            _ => Ok((predicate.clone(), false)),
        }
    }

    fn sql_link_ids(&self, scope: u32, area: u16, attribute: u16, predicate: &P) -> Result<Arc<Vec<u32>>, String> {
        let key = (scope, area, format!("{predicate:?}"));
        if let Some(ids) = self.sql_links.borrow().entries.get(&key) { return Ok(ids.clone()); }
        let mut pending = BTreeSet::new();
        let mut by_mount = BTreeMap::new();
        for mount in self.mounts(scope)? {
            crate::execution::check()?;
            let ids = match self.engine.indexed_volume(&mount.key, area, predicate)? {
                Some(ids) => ids,
                None => self.extra.indexed_volume(&mount.key, area, predicate)?.unwrap_or_default(),
            };
            pending.extend(ids.iter().copied());
            by_mount.insert(mount.volume.id, ids);
        }
        let mut matched = Vec::new();
        for mount in self.mounts(scope)?.iter().rev() {
            if pending.is_empty() { break; }
            crate::execution::check()?;
            let ids = pending.iter().copied().collect::<Vec<_>>();
            let entries = match self.engine.lookup_entries(&mount.key, &ids)? {
                Some(entries) => entries,
                None => self.extra.lookup_entries(&mount.key, &ids)?.ok_or("SQL link volume is not mounted")?,
            };
            let hits = &by_mount[&mount.volume.id];
            let mut inspect = Vec::new();
            for entry in entries {
                if entry.block == u32::MAX {
                    pending.remove(&entry.oid);
                } else if hits.binary_search(&entry.oid).is_ok() {
                    pending.remove(&entry.oid);
                    matched.push(entry.oid);
                } else {
                    inspect.push(entry.oid);
                }
            }
            if inspect.is_empty() { continue; }
            let mut inspect_field = |oid, record: Option<(u16, Vec<(u16, u32)>)>| {
                // A present nonmatching value masks older values. A missing
                // field leaves the older index visible. Tombstones and an area
                // change stop resolution, so an older object cannot reappear.
                if record.as_ref().is_none_or(|(id, links)|
                    *id != area || links.iter().any(|(field, _)| *field == attribute)) {
                    pending.remove(&oid);
                }
                Ok(())
            };
            if self.engine.visit_links(&mount.key, &inspect, &mut inspect_field)?.is_none() {
                self.extra.visit_links(&mount.key, &inspect, &mut inspect_field)?
                    .ok_or("SQL link volume is not mounted")?;
            }
        }
        matched.sort_unstable();
        let ids = Arc::new(matched);
        self.sql_links.borrow_mut().insert(key, ids.clone());
        Ok(ids)
    }
}
