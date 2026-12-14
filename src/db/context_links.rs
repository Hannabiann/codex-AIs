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
        let restriction = self.sql_link_restriction(scope, area, predicate)?;
        self.resolve_sql_links_in(scope, area, predicate, restriction.as_deref())
    }

    // A section index can contain most of a court's cases. Do not resolve its
    // complete historical membership before an independent exact lookup.
    // Only top-level conjuncts can restrict every solution. In particular,
    // never select a driver from just one branch of an OR or from a NOT.
    fn sql_link_restriction(
        &self, scope: u32, area: &super::super::schema::Area, predicate: &P,
    ) -> Result<Option<Vec<u32>>, String> {
        fn sensitive(p: &P) -> bool {
            match p {
                P::And(a, b) | P::Or(a, b) => sensitive(a) || sensitive(b),
                P::Not(inner) => sensitive(inner),
                // Native LIKE can switch semantics at ten candidates.
                P::Text { pattern, .. } => pattern.requires_index_semantics(),
                _ => false,
            }
        }
        fn terms<'a>(p: &'a P, out: &mut Vec<&'a P>) {
            match p {
                P::And(a, b) => { terms(a, out); terms(b, out); }
                P::Or(..) | P::Not(..) => {}
                _ => out.push(p),
            }
        }
        let mut parts = Vec::new();
        terms(predicate, &mut parts);
        if !parts.iter().any(|p| historical_section(p, area)) || sensitive(predicate) {
            return Ok(None);
        }
        let driver = parts.into_iter().filter(|p| match p {
            P::Oid(_) | P::None => true,
            P::Set { attribute: None, ids } => ids.len() <= 64,
            P::OidRange { lower, upper } => upper.saturating_sub(*lower) <= 64,
            // Evaluate the original LIKE, not an equality substitution.
            P::Text { attribute, kind: 2, like, folded, .. } =>
                (!like || !folded.contains(['*', '?']))
                    && area.fields.get(attribute).is_some_and(|f| f.flags & 1 != 0),
            _ => false,
        }).min_by_key(|p| p.index_cost());
        let Some(driver) = driver else { return Ok(None) };
        let ids = if let Some(ids) = driver.oid_candidates() { ids }
            else { match self.indexed_query(scope, area.id, driver, None) {
                Ok(ids) => ids,
                // Candidate discovery is optional. A broad independent term
                // must not add a limit error to a narrow combined query.
                Err(e) if e.contains("limit") => return Ok(None),
                Err(e) => return Err(e),
            } };
        // Large selections use the existing complete, reusable membership cache.
        Ok((ids.len() <= 4096).then_some(ids))
    }

    fn resolve_sql_links_in(
        &self, scope: u32, area: &super::super::schema::Area, predicate: &P,
        restriction: Option<&[u32]>,
    ) -> Result<(P, bool), String> {
        match predicate {
            P::And(a, b) | P::Or(a, b) => {
                let (a, aa) = self.resolve_sql_links_in(scope, area, a, restriction)?;
                let (b, bb) = self.resolve_sql_links_in(scope, area, b, restriction)?;
                Ok((if matches!(predicate, P::And(..)) { P::And(Box::new(a), Box::new(b)) }
                    else { P::Or(Box::new(a), Box::new(b)) }, aa || bb))
            }
            // Native NOT/NOT IN are record predicates; double negation restores
            // the positive index path. Do not complement the historical set.
            P::Not(inner) => match inner.as_ref() {
                P::Not(positive) => self.resolve_sql_links_in(scope, area, positive, restriction),
                _ => Ok((predicate.clone(), false)),
            },
            P::Link { attribute, .. } | P::Set { attribute: Some(attribute), .. }
                // DB4's standard section field is attribute 2 referencing area
                // 5. This is schema metadata, not a court/OID or form-name test.
                // Other link fields mask older copies even when now empty.
                if historical_section(predicate, area) => {
                let ids = self.sql_link_ids(scope, area.id, *attribute, predicate, restriction)?;
                Ok((P::Set { attribute: None, ids }, true))
            }
            _ => Ok((predicate.clone(), false)),
        }
    }

    fn sql_link_ids(&self, scope: u32, area: u16, attribute: u16, predicate: &P, restriction: Option<&[u32]>) -> Result<Arc<Vec<u32>>, String> {
        let key = (scope, area, format!("{predicate:?}"));
        if let Some(ids) = self.sql_links.borrow().entries.get(&key) {
            return Ok(match restriction {
                Some(selected) => Arc::new(selected.iter().copied().filter(|id| ids.binary_search(id).is_ok()).collect()),
                None => ids.clone(),
            });
        }
        if restriction.is_some_and(|ids| ids.is_empty()) { return Ok(Arc::new(Vec::new())); }
        let restricted = restriction.map(|ids| P::And(
            Box::new(P::Set { attribute: None, ids: Arc::new(ids.to_vec()) }),
            Box::new(predicate.clone()),
        ));
        let lookup = restricted.as_ref().unwrap_or(predicate);
        let mut pending = BTreeSet::new();
        let mut by_mount = BTreeMap::new();
        for mount in self.mounts(scope)? {
            crate::execution::check()?;
            let ids = match self.engine.indexed_volume(&mount.key, area, lookup)? {
                Some(ids) => ids,
                None => self.extra.indexed_volume(&mount.key, area, lookup)?.unwrap_or_default(),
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
        // Partial membership must never poison a later unrestricted query.
        if restriction.is_none() { self.sql_links.borrow_mut().insert(key, ids.clone()); }
        Ok(ids)
    }
}

fn historical_section(predicate: &P, area: &super::super::schema::Area) -> bool {
    match predicate {
        P::Link { attribute, .. } | P::Set { attribute: Some(attribute), .. } =>
            *attribute == 2 && area.fields.get(attribute)
                .is_some_and(|f| f.kind == 5 && f.reference == 5 && f.flags & 1 != 0),
        _ => false,
    }
}
