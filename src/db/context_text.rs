//! Document CONTAINS. The dictionary is shared by every area of a volume.
//! For a short area or an indexed OID restriction, checking the visible
//! records directly avoids expanding a common word over unrelated documents.
use super::{Contexts, Db4Engine, Mount};
use crate::db::{
    fields::Record,
    mainkey::{word_index, MainKey},
    schema::Area,
    text_query::{self, Query, Term, Word},
};
use std::{collections::BTreeSet, ops::Deref};

type Ids = BTreeSet<u32>;
const DIRECT_LIMIT: usize = 512;
const CANDIDATE_LIMIT: usize = 500_000;

impl<E: Deref<Target = Db4Engine>> Contexts<E> {
    pub(super) fn text_index<T>(
        &self,
        mount: &Mount,
        f: impl FnOnce(&mut MainKey) -> Result<T, String>,
    ) -> Result<T, String> {
        // Respect report snapshots, in-flight cascades and the reader epoch.
        if let Some(v) = self.engine.volume_id(&mount.key)? {
            self.engine.with_reader(v, f)
        } else if let Some(v) = self.extra.volume_id(&mount.key)? {
            self.extra.with_reader(v, f)
        } else {
            Err(format!("unmounted text index: {}", mount.key))
        }
    }

    pub(super) fn context_search(
        &self,
        scope: u32,
        area: &Area,
        text: &str,
        restriction: Option<&Ids>,
    ) -> Result<Vec<u32>, String> {
        let expr = text_query::parse_at(text, &self.root)?;
        let mut ids = Ids::new();
        if let Some(selected) = restriction.filter(|r| r.len() <= DIRECT_LIMIT) {
            ids.extend(selected);
        } else {
            // Plan each volume once. A large area in the database may be
            // empty or have only a handful of members in a particular volume.
            let mut indexed = Vec::new();
            let mut unindexed = Vec::new();
            for mount in self
                .mounts(scope)?
                .iter()
                .filter(|m| m.schema.areas.contains_key(&area.id))
            {
                let plan = self.text_index(mount, |tree| {
                    if let Some(ids) = tree.small_area(area.id, DIRECT_LIMIT)? {
                        Ok(Plan::Direct(ids))
                    } else if tree.word_index_root()?.is_some() {
                        Ok(Plan::Indexed)
                    } else {
                        tree.scan_reader().map(Box::new).map(Plan::WithoutWords)
                    }
                })?;
                match plan {
                    Plan::Direct(members) => {
                        ids.extend(
                            members
                                .into_iter()
                                .filter(|id| restriction.is_none_or(|r| r.contains(id))),
                        );
                    }
                    Plan::Indexed => indexed.push(mount),
                    Plan::WithoutWords(reader) => unindexed.push((mount, reader)),
                }
            }
            if !indexed.is_empty() {
                ids.extend(expr.candidates(restriction, &mut |word, within| {
                    self.context_word(&indexed, area.id, word, within)
                })?);
            }
            for (m, mut reader) in unindexed {
                crate::execution::check()?;
                ids.extend(
                    scan_without_words(&mut reader, area, &expr, restriction)
                        .map_err(|e| format!("{}: {e}", m.key))?,
                );
            }
        }
        let mut result = Vec::new();
        for id in ids {
            crate::execution::check()?;
            // Resolve again in mount order. An older copy of this OID may
            // have been replaced, moved to another area, or deleted.
            if let Some((r, _)) = self.record(scope, id)? {
                if r.area == area.id && matches(&expr, &r, area) {
                    result.push(id);
                }
            }
        }
        Ok(result)
    }

    fn context_word(
        &self,
        indexed: &[&Mount],
        area: u16,
        word: &Word,
        restriction: Option<&Ids>,
    ) -> Result<Ids, String> {
        // After another term narrows an intersection, a full dictionary
        // walk cannot improve on testing the remaining few records below.
        if let Some(ids) = restriction.filter(|r| r.len() <= DIRECT_LIMIT) {
            return Ok(ids.clone());
        }
        let seeks = word.seeks();
        if seeks.iter().any(|(s, _)| s.is_empty()) {
            if let Some(ids) = restriction.filter(|r| r.len() <= CANDIDATE_LIMIT) {
                return Ok(ids.clone());
            }
        }
        let mut out = Ids::new();
        for m in indexed {
            self.text_index(m, |tree| {
                index_hits(tree, area, word, &seeks, restriction, &mut out)
            })
            .map_err(|e| format!("{}: {e}", m.key))?;
        }
        Ok(out)
    }
}

enum Plan {
    Direct(Vec<u32>),
    Indexed,
    WithoutWords(Box<MainKey>),
}

fn scan_without_words(
    tree: &mut MainKey,
    area: &Area,
    expr: &Query,
    restriction: Option<&Ids>,
) -> Result<Vec<u32>, String> {
    let mut keys = expr
        .scan_prefixes(&|key| tree.text_hint(area.id, key).map(|ids| ids.len()))
        .unwrap_or_default();
    if !keys.is_empty() {
        let cached: Option<Vec<_>> = keys
            .iter()
            .map(|key| tree.text_hint(area.id, key))
            .collect();
        if let Some(hits) = cached {
            return Ok(hits
                .iter()
                .flat_map(|ids| ids.iter().copied())
                .filter(|id| restriction.is_none_or(|r| r.contains(id)))
                .collect());
        }
        for key in &mut keys {
            key.truncate(8);
        }
        keys.dedup();
    }
    let candidates = if let Some(selected) = restriction {
        selected.iter().copied().collect()
    } else {
        tree.area_candidates(area.id, crate::ks::sql::MAX_INDEX_CANDIDATES)?
    };
    // Include all potential string fields in the hint even if their current
    // schema is more restrictive. A shared file can be mounted in several bases.
    let hint = (restriction.is_none() && keys.len() == 1).then(|| keys[0].clone());
    tree.scan_with_hint(
        area.id,
        &candidates,
        CANDIDATE_LIMIT,
        hint,
        |record| {
            keys.is_empty()
                || record
                    .fields
                    .iter()
                    .filter(|f| f.wire_type == 4 || (matches!(f.wire_type, 2 | 3) && f.id != 1))
                    .filter_map(|f| crate::document::bytes(f).ok())
                    .any(|b| {
                        keys.iter()
                            .any(|key| crate::db::word_tokens::may_contain(b, key))
                    })
        },
        |record| matches(expr, record, area),
    )
}

fn index_hits(
    tree: &mut MainKey,
    area: u16,
    word: &Word,
    seeks: &[(String, bool)],
    restriction: Option<&Ids>,
    out: &mut Ids,
) -> Result<(), String> {
    let mut add = |oid| {
        out.insert(oid);
        if out.len() > CANDIDATE_LIMIT {
            return Err(format!(
                "context candidate limit ({CANDIDATE_LIMIT}); narrow the search"
            ));
        }
        Ok(())
    };
    // A prior SQL restriction already identifies the target area. Otherwise,
    // verify sparse hits by their record headers. For a common word it is
    // cheaper to decode the membership index once and intersect in memory.
    let mut sparse = Ids::new();
    let mut members = None;
    for (key, prefix) in seeks {
        let (key, _, bad) = encoding_rs::WINDOWS_1251.encode(key);
        if bad {
            return Err("context word cannot be encoded as CP1251".into());
        }
        tree.visit_word_entries(&key, *prefix, |tree, raw, entry| {
            if !word.matches(&crate::db::decode(raw)) {
                return Ok(());
            }
            for (oid, weight) in word_index::postings(entry)? {
                // Words shared by title and body carry a different weight.
                if weight == 0x600 {
                    continue;
                }
                if let Some(allowed) = restriction {
                    if allowed.contains(&oid) {
                        add(oid)?;
                    }
                    continue;
                }
                if members.is_none() {
                    sparse.insert(oid);
                    if sparse.len() < DIRECT_LIMIT {
                        continue;
                    }
                    let area_ids =
                        tree.area_candidates(area, crate::ks::sql::MAX_INDEX_CANDIDATES)?;
                    for id in std::mem::take(&mut sparse) {
                        if area_ids.binary_search(&id).is_ok() {
                            add(id)?;
                        }
                    }
                    members = Some(area_ids);
                } else if members
                    .as_ref()
                    .is_some_and(|ids| ids.binary_search(&oid).is_ok())
                {
                    add(oid)?;
                }
            }
            Ok(())
        })?;
    }
    for id in sparse {
        crate::execution::check()?;
        if let Some(entry) = tree.lookup_including_deleted(id)? {
            if entry.block != u32::MAX && tree.record_metadata(entry)?.area == area {
                add(id)?;
            }
        }
    }
    Ok(())
}

fn matches(expr: &Query, record: &Record, area: &Area) -> bool {
    // Older records may retain a physical Text field whose definition
    // has since been removed. Ordinary names belong to KODEKS_NAME.
    let fields = || {
        record
            .fields
            .iter()
            .filter(|f| {
                f.wire_type == 4
                    || (matches!(f.wire_type, 2 | 3)
                        && f.id != 1
                        && area
                            .fields
                            .get(&f.id)
                            .is_some_and(|def| def.flags & 32 != 0))
            })
            .filter_map(|f| crate::document::bytes(f).ok())
            .filter(|b| !b.is_empty())
    };
    expr.evaluate(&|term| match term {
        Term::Word(word) => fields().any(|bytes| {
            crate::db::word_tokens::any(bytes, false, false, |token| {
                word.matches(&crate::db::decode(token))
            })
        }),
        Term::Phrase(words) => fields().any(|bytes| {
            let tokens = text_query::words(&crate::db::decode(bytes));
            near_in_order(words, &tokens)
        }),
    })
}

// For a quoted K5 query one intervening word is allowed. Each prefix
// keeps its most recent matching position, so repeated terms and
// overlapping sequences do not require backtracking through the text.
fn near_in_order(words: &[Word], tokens: &[String]) -> bool {
    let mut last = vec![None; words.len()];
    for (pos, token) in tokens.iter().enumerate() {
        for (i, word) in words.iter().enumerate() {
            if i > 0 && last[i - 1].is_none_or(|prev| pos - prev > 2) {
                continue;
            }
            if word.matches(token) {
                if i + 1 == words.len() {
                    return true;
                }
                last[i] = Some(pos);
            }
        }
    }
    false
}
