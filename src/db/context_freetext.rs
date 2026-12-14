//! Seek the actual dictionary forms. Bounded SQL selections know their
//! winning volumes. For a whole area resolve overlays for all terms at once.
use super::{Contexts, DatabaseHost, Db4Engine};
use crate::db::{free_text, morphology};
use crate::ks::sql::BoundPredicate as P;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;
use std::sync::Arc;

type Ids = BTreeSet<u32>;
type Scores = BTreeMap<u32, u32>;

pub(super) fn ordered_ids(result: &free_text::ResultData, order: &[(String, bool)]) -> Vec<u32> {
    if order.is_empty() || order[0].0.eq_ignore_ascii_case("OID") {
        return if order.first().is_some_and(|(_, desc)| *desc) {
            result.ranks.keys().rev().copied().collect()
        } else {
            result.ranks.keys().copied().collect()
        };
    }
    let order: Vec<_> = order
        .iter()
        .map(|(key, desc)| (key.eq_ignore_ascii_case("OID"), *desc))
        .collect();
    let mut rows: Vec<_> = result.ranks.iter().map(|(&id, &rank)| (id, rank)).collect();
    if !order.is_empty() {
        rows.sort_by(|a, b| {
            for &(oid, descending) in &order {
                let cmp = if oid { a.0.cmp(&b.0) } else { a.1.cmp(&b.1) };
                if !cmp.is_eq() {
                    return if descending { cmp.reverse() } else { cmp };
                }
            }
            std::cmp::Ordering::Equal
        });
    }
    rows.into_iter().map(|(id, _)| id).collect()
}

// IN can bind to a tree of equalities. Only a union of explicit identities
// is guaranteed to have passed the SQL cursor's per-record area check.
fn oid_list(p: &P) -> bool {
    match p {
        P::None
        | P::Oid(_)
        | P::Set {
            attribute: None, ..
        } => true,
        P::Or(a, b) => oid_list(a) && oid_list(b),
        _ => false,
    }
}

// All at the root also denotes a subquery whose statistics cover the whole
// area. Never use the smaller candidate set as its frequency denominator.
fn oid_filter(p: &P) -> bool {
    match p {
        P::OidRange { .. } => true,
        P::And(a, b) => {
            (matches!(**a, P::All) || oid_filter(a)) && (matches!(**b, P::All) || oid_filter(b))
        }
        _ => oid_list(p),
    }
}

struct Family {
    groups: Vec<Vec<Vec<u8>>>,
    exact: Vec<u8>,
}

impl Family {
    fn new(dictionary: &morphology::Dictionary, word: &str) -> Self {
        let (forms, in_dictionary) = dictionary.forms_with_origin(word);
        let exact = if in_dictionary {
            encoding_rs::WINDOWS_1251.encode(word).0.into_owned()
        } else {
            Vec::new()
        };
        // Same scope for the title multiplier as morphology::prefixes.
        let mut groups = BTreeMap::<u8, Vec<Vec<u8>>>::new();
        for form in forms {
            let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(&form);
            if !bad && (1..=32).contains(&bytes.len()) {
                groups.entry(bytes[0]).or_default().push(bytes.into_owned());
            }
        }
        for forms in groups.values_mut() {
            forms.sort_unstable();
        }
        Self {
            groups: groups.into_values().collect(),
            exact,
        }
    }

    fn weights(
        &self,
        index: &mut crate::db::mainkey::MainKey,
        ids: &[u32],
    ) -> Result<Postings, String> {
        let mut list = Vec::new();
        for forms in &self.groups {
            let hits = index.area_weights(forms, ids, &self.exact)?;
            if list.is_empty() {
                list = hits;
            } else {
                list.extend(hits);
            }
        }
        if self.groups.len() > 1 {
            list.sort_unstable_by_key(|p| p.0);
            list.dedup_by(|a, b| {
                if a.0 != b.0 {
                    return false;
                }
                b.1 = b.1.saturating_add(a.1);
                true
            });
        }
        Ok(list)
    }
}

// Each list contains one entry per live OID, ordered by OID. Even a posting
// with zero weight contributes to its term's document frequency.
type Postings = Vec<(u32, u32)>;
type SharedPostings = Arc<[(u32, u32)]>;
pub(super) type TermCache = super::ClockCache<(u32, u16, String), SharedPostings>;
pub(super) struct Selected(BTreeMap<String, SharedPostings>);

impl Selected {
    pub(super) fn intersect(&self, terms: &[String]) -> free_text::ResultData {
        let mut result = free_text::ResultData::default();
        let mut lists = Vec::with_capacity(terms.len());
        for term in terms {
            let scores = &self.0[term];
            result.statistics.push((term.clone(), scores.len() as u64));
            lists.push(scores);
        }
        // Keep statistics in input order, including repeated positions.
        lists.sort_unstable_by_key(|list| list.len());
        let (first, rest) = lists.split_first().unwrap();
        result.ranks = first
            .iter()
            .filter_map(|&(id, mut score)| {
                for other in rest {
                    let i = other.binary_search_by_key(&id, |p| p.0).ok()?;
                    score = score.saturating_add(other[i].1);
                }
                (score != 0).then_some((id, score))
            })
            .collect();
        result
    }

    pub(super) fn scores(&self, word: &str, subset: Option<&Ids>) -> Scores {
        let list = &self.0[word];
        if let Some(ids) = subset.filter(|ids| ids.len() < list.len() / 16) {
            return ids
                .iter()
                .filter_map(|&id| {
                    let i = list.binary_search_by_key(&id, |p| p.0).ok()?;
                    (list[i].1 != 0).then_some(list[i])
                })
                .collect();
        }
        list.iter()
            .filter_map(|&(id, score)| {
                (score != 0 && subset.is_none_or(|s| s.contains(&id))).then_some((id, score))
            })
            .collect()
    }
}

impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    fn area_postings(
        &self,
        scope: u32,
        area: u16,
        terms: &[String],
    ) -> Result<Option<Selected>, String> {
        let start = std::time::Instant::now();
        self.refresh_writes();
        let epoch = self.write_epoch.get();
        let dictionary = morphology::load(&self.root)?;
        // Only whole-area frequencies are reusable across search phrases.
        // Link propagation, widening and min/max scaling remain query-local.
        let mut postings = BTreeMap::new();
        let mut families = Vec::new();
        for word in terms.iter().collect::<BTreeSet<_>>() {
            let key = (scope, area, word.clone());
            if let Some(scores) = self.area_terms.borrow_mut().get(&key).cloned() {
                postings.insert(word.clone(), scores);
            } else {
                families.push((word.clone(), Family::new(&dictionary, word)));
            }
        }
        if families.is_empty() {
            return Ok(Some(Selected(postings)));
        }
        let mut pending = BTreeMap::new();
        let mut budget = 0usize;
        // Read a volume's area index once for all families. Don't resolve
        // MainKey under the volume reader lock: that would reenter it.
        for mount in self.mounts(scope)? {
            if !mount.schema.areas.contains_key(&area) {
                continue;
            }
            let lists = self.text_index(mount, |index| {
                let ids = index.area_candidates(area, crate::ks::sql::MAX_INDEX_CANDIDATES)?;
                let mut lists = Vec::with_capacity(families.len());
                for (_, family) in &families {
                    let list = family.weights(index, &ids)?;
                    budget += list.len();
                    // Budget for compact (OID, score) pairs. Beyond it use
                    // progressive intersection without truncating results.
                    if budget > crate::ks::sql::MAX_INDEX_CANDIDATES {
                        return Ok(None);
                    }
                    lists.push(list);
                }
                Ok(Some(lists))
            })?;
            let Some(lists) = lists else { return Ok(None) };
            pending.insert(mount.volume.id, lists);
        }
        let read = start.elapsed();
        let mut winners = BTreeMap::<u32, Vec<u32>>::new();
        self.merge_indexed_query_visit(
            scope,
            area,
            None,
            |mount| {
                let Some(lists) = pending.get(&mount.volume.id) else {
                    return Ok(Vec::new());
                };
                let mut ids: Vec<_> = lists.iter().flatten().map(|p| p.0).collect();
                if lists.len() > 1 {
                    ids.sort_unstable();
                    ids.dedup();
                }
                Ok(ids)
            },
            |id, volume| winners.entry(volume).or_default().push(id),
        )?;
        let resolved = start.elapsed();
        let mut by_term = vec![Postings::new(); families.len()];
        for (volume, live) in winners {
            let lists = pending
                .remove(&volume)
                .ok_or("FREETEXT missing winning volume")?;
            for (dest, list) in by_term.iter_mut().zip(lists) {
                crate::execution::check()?;
                let mut i = 0;
                for (id, score) in list {
                    while i < live.len() && live[i] < id {
                        i += 1;
                    }
                    if live.get(i) == Some(&id) {
                        dest.push((id, score));
                    }
                }
            }
        }
        for ((word, _), mut scores) in families.into_iter().zip(by_term) {
            crate::execution::check()?;
            scores.sort_unstable_by_key(|p| p.0);
            let rarity = free_text::rarity(scores.len() as u64);
            for (_, score) in &mut scores {
                *score = score.saturating_mul(rarity);
            }
            let scores: SharedPostings = scores.into();
            if epoch == crate::db::writer::epoch() {
                let bytes = std::mem::size_of_val(&*scores);
                self.area_terms.borrow_mut().insert(
                    (scope, area, word.clone()),
                    scores.clone(),
                    bytes,
                    32 * 1024 * 1024,
                    128,
                );
            }
            postings.insert(word, scores);
        }
        if std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1") {
            eprintln!(
                "FREETEXT area: read={} ms, versions={} ms, total={} ms, postings={budget}",
                read.as_millis(),
                (resolved - read).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(Some(Selected(postings)))
    }

    pub(super) fn selected_postings(
        &self,
        scope: u32,
        area: u16,
        terms: &[String],
        restriction: Option<&Ids>,
        statistics_filter: &P,
    ) -> Result<Option<Selected>, String> {
        if restriction.is_none() && matches!(statistics_filter, P::All) {
            return self.area_postings(scope, area, terms);
        }
        // Planning threshold only. Larger selections use the general path.
        let Some(ids) = restriction.filter(|ids| {
            ids.len() <= 65_536
                && ids.len() * terms.len() <= 1_000_000
                && oid_filter(statistics_filter)
        }) else {
            return Ok(None);
        };
        let started = std::time::Instant::now();
        self.refresh_writes();
        let missing: Vec<_> = {
            let mut cache = self.record_mounts.borrow_mut();
            ids.iter()
                .copied()
                .filter(|&id| cache.get(&(scope, id)).is_none())
                .collect()
        };
        if !missing.is_empty() {
            self.prepare_cursor(scope, &missing)?;
        }
        let mut by_mount = BTreeMap::<u32, Vec<u32>>::new();
        {
            let mut cache = self.record_mounts.borrow_mut();
            for &id in ids {
                let Some(Some(volume)) = cache.get(&(scope, id)).copied() else {
                    return Ok(None);
                };
                by_mount.entry(volume).or_default().push(id);
            }
        }
        let mounts: Vec<_> = self
            .mounts(scope)?
            .iter()
            .filter_map(|mount| {
                let selected = by_mount.get(&mount.volume.id)?;
                mount
                    .schema
                    .areas
                    .contains_key(&area)
                    .then_some((mount, selected))
            })
            .collect();
        if mounts.len() != by_mount.len() {
            return Ok(None);
        }
        let dictionary = morphology::load(&self.root)?;
        let mut postings = BTreeMap::new();
        for word in terms {
            crate::execution::check()?;
            if postings.contains_key(word) {
                continue;
            }
            let family = Family::new(&dictionary, word);
            let mut scores = Postings::new();
            for &(mount, selected) in &mounts {
                scores.extend(self.text_index(mount, |index| family.weights(index, selected))?);
            }
            scores.sort_unstable_by_key(|p| p.0);
            // Count over the full SQL restriction, before term intersection.
            let rarity = free_text::rarity(scores.len() as u64);
            for (_, score) in &mut scores {
                *score = score.saturating_mul(rarity);
            }
            postings.insert(word.clone(), scores.into());
        }
        if std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1") {
            eprintln!(
                "FREETEXT selected: {} ms, ids={}, mounts={}, terms={}",
                started.elapsed().as_millis(),
                ids.len(),
                mounts.len(),
                postings.len()
            );
        }
        Ok(Some(Selected(postings)))
    }
}
