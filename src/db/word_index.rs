//! WordsPositionsDocs K(ffff,2).
//! Keys are a length-prefixed word, first OID, count, BE128 OID
//! deltas, and per-document frequencies. Compressed S frames use MainKey.
use super::{u16at, u32at, MainKey};
use std::collections::{BTreeMap, BTreeSet, HashSet};

fn number(data: &[u8], at: &mut usize) -> Result<u32, String> {
    let mut value = 0u32;
    for _ in 0..5 {
        let b = *data.get(*at).ok_or("truncated word index integer")?;
        *at += 1;
        value = value
            .checked_mul(128)
            .and_then(|v| v.checked_add((b & 127) as u32))
            .ok_or("word index integer overflow")?;
        if b & 128 == 0 {
            return Ok(value);
        }
    }
    Err("word index integer overflow".into())
}
pub(crate) fn key(data: &[u8]) -> Result<(&[u8], u32), String> {
    let n = (*data.first().ok_or("empty word index entry")? & 127) as usize;
    if n == 0 || n > 32 || data.len() < n + 6 {
        return Err("invalid word index key".into());
    }
    Ok((&data[1..n + 1], u32at(data, n + 1)))
}
pub(crate) fn postings(data: &[u8]) -> Result<Vec<(u32, u32)>, String> {
    let (word, first) = key(data)?;
    let count = data[word.len() + 5] as usize;
    if count == 0 || count > 250 {
        return Err("invalid word index document count".into());
    }
    let mut at = word.len() + 6;
    let mut out = Vec::with_capacity(count);
    let mut id = first;
    out.push((id, 255));
    for _ in 1..count {
        let delta = number(data, &mut at)?;
        if delta == 0 {
            return Err("duplicate word index document".into());
        }
        id = id.checked_add(delta).ok_or("word index OID overflow")?;
        out.push((id, 255));
    }
    if data[0] & 128 == 0 {
        for (_, f) in &mut out {
            *f = number(data, &mut at)?;
        }
    }
    if at != data.len() {
        return Err("trailing word index entry bytes".into());
    }
    Ok(out)
}

fn posting_weight(frequency: u32, exact: bool) -> (u32, bool) {
    if frequency == 65535 {
        return (0, false);
    }
    let title = frequency & 0x200 != 0;
    let weight = match frequency {
        0x600 => 254 / 4,
        _ if title => frequency & !255,
        _ => frequency,
    };
    (if exact { weight * 3 / 2 } else { weight }, title)
}

type WordKey<'a> = (&'a [u8], u32);

#[derive(Clone, Copy)]
enum Probe<'a> {
    Word(&'a [u8], bool),
    // Sorted by the raw dictionary bytes, not Unicode collation.
    Forms(&'a [Vec<u8>], u32, u32),
}

impl Probe<'_> {
    fn child(self, lower: Option<WordKey<'_>>, upper: Option<WordKey<'_>>) -> bool {
        match self {
            Self::Word(word, prefix) => {
                lower.is_none_or(|(w, _)| w <= word || (prefix && w.starts_with(word)))
                    && upper.is_none_or(|(w, _)| w >= word)
            }
            Self::Forms(forms, lo, hi) => {
                // Separators own their postings. The open child interval must
                // overlap at least one closed (form, lo)..=(form, hi) range.
                let i = lower.map_or(0, |l| forms.partition_point(|w| (w.as_slice(), hi) <= l));
                forms
                    .get(i)
                    .is_some_and(|w| upper.is_none_or(|u| (w.as_slice(), lo) < u))
            }
        }
    }

    fn matches(self, (key, first): WordKey<'_>) -> bool {
        match self {
            Self::Word(word, prefix) => key == word || (prefix && key.starts_with(word)),
            // A packet starting before lo can still contain the first wanted OID.
            Self::Forms(forms, _, hi) => {
                first <= hi && forms.binary_search_by(|w| w.as_slice().cmp(key)).is_ok()
            }
        }
    }
}

impl MainKey {
    /// Read-only diagnostic: retain the stored frequencies, before search
    /// ranking applies title and exact-match multipliers.
    pub(crate) fn inspect_word_index(&mut self) -> Result<Vec<(Vec<u8>, u32, u32)>, String> {
        let tree = self.writer_tree(65535, 2, None)?;
        let mut out = Vec::new();
        for item in tree.items {
            let (word, _) = key(&item)?;
            for (oid, frequency) in postings(&item)? {
                out.push((word.to_vec(), oid, frequency));
            }
        }
        Ok(out)
    }
    pub fn word_candidates(
        &mut self,
        word: &[u8],
        prefix: bool,
        restrict: Option<&BTreeSet<u32>>,
    ) -> Result<Vec<u32>, String> {
        Ok(self.word_hits(word, prefix, None, restrict, 10000)?.0)
    }
    pub fn word_hits(
        &mut self,
        word: &[u8],
        prefix: bool,
        morphology: Option<&BTreeSet<String>>,
        restrict: Option<&BTreeSet<u32>>,
        limit: usize,
    ) -> Result<(Vec<u32>, Vec<u32>), String> {
        let (ids, statistics, _) =
            self.word_weights(word, prefix, morphology, restrict, limit, None, None)?;
        Ok((ids, statistics))
    }
    pub fn word_weights(
        &mut self,
        word: &[u8],
        prefix: bool,
        morphology: Option<&BTreeSet<String>>,
        restrict: Option<&BTreeSet<u32>>,
        limit: usize,
        exact: Option<&[u8]>,
        statistics_ids: Option<&[u32]>,
    ) -> Result<(Vec<u32>, Vec<u32>, BTreeMap<u32, u32>), String> {
        if word.is_empty() || word.len() > 32 {
            return Err("context search word length must be 1..32 bytes".into());
        }
        self.collect_weights(
            Probe::Word(word, prefix),
            morphology,
            restrict,
            limit,
            exact,
            statistics_ids,
        )
    }

    // Sorted flat postings for a whole area. A word can occur in several
    // forms in one document. Apply the title multiplier once per family.
    pub(in crate::db) fn area_weights(
        &mut self,
        forms: &[Vec<u8>],
        ids: &[u32],
        exact: &[u8],
    ) -> Result<Vec<(u32, u32)>, String> {
        let (Some(&lo), Some(&hi)) = (ids.first(), ids.last()) else {
            return Ok(Vec::new());
        };
        // Avoid allocating an entire area's worth of scores for a rare term.
        // For common words switch to direct accumulation by area position.
        #[derive(Default, Clone, Copy)]
        struct Hit {
            weight: u32,
            title: bool,
            present: bool,
        }
        impl Hit {
            fn add(&mut self, weight: u32, title: bool) {
                self.weight = self.weight.saturating_add(weight);
                self.title |= title;
                self.present = true;
            }
            fn score(self) -> u32 {
                if self.title {
                    self.weight.saturating_mul(4)
                } else {
                    self.weight
                }
            }
        }
        let mut sparse = Vec::<(usize, u32, bool)>::new();
        let mut weights = Vec::<Hit>::new();
        let mut count = 0;
        let mut at = 0;
        self.visit_probe(Probe::Forms(forms, lo, hi), |_, key, entry| {
            let boost = exact.is_empty() || key == exact;
            let packet = postings(entry)?;
            // Both the area index and a single spelling are in OID order.
            // A new spelling can restart below the preceding packet.
            if at == ids.len() || ids[at] > packet[0].0 {
                at = ids.partition_point(|&id| id < packet[0].0);
            }
            for (id, freq) in packet {
                if at >= ids.len() {
                    break;
                }
                if ids[at] < id {
                    if ids.get(at + 16).is_some_and(|&v| v < id) {
                        at += ids[at..].partition_point(|&v| v < id);
                    } else {
                        while at < ids.len() && ids[at] < id {
                            at += 1;
                        }
                    }
                }
                if ids.get(at) == Some(&id) {
                    let (weight, title) = posting_weight(freq, boost);
                    if weights.is_empty() && sparse.len() < ids.len() / 32 {
                        sparse.push((at, weight, title));
                    } else {
                        if weights.is_empty() {
                            weights.resize(ids.len(), Hit::default());
                            for (i, w, t) in sparse.drain(..) {
                                count += usize::from(!weights[i].present);
                                weights[i].add(w, t);
                            }
                        }
                        count += usize::from(!weights[at].present);
                        weights[at].add(weight, title);
                    }
                    at += 1;
                }
            }
            Ok(())
        })?;
        if weights.is_empty() {
            sparse.sort_unstable_by_key(|h| h.0);
            return Ok(sparse
                .chunk_by(|a, b| a.0 == b.0)
                .map(|group| {
                    let mut hit = Hit::default();
                    for &(_, weight, title) in group {
                        hit.add(weight, title);
                    }
                    (ids[group[0].0], hit.score())
                })
                .collect());
        }
        let mut hits = Vec::with_capacity(count);
        for (&id, hit) in ids.iter().zip(weights) {
            if hit.present {
                hits.push((id, hit.score()));
            }
        }
        Ok(hits)
    }

    fn collect_weights(
        &mut self,
        probe: Probe<'_>,
        morphology: Option<&BTreeSet<String>>,
        restrict: Option<&BTreeSet<u32>>,
        limit: usize,
        exact: Option<&[u8]>,
        statistics_ids: Option<&[u32]>,
    ) -> Result<(Vec<u32>, Vec<u32>, BTreeMap<u32, u32>), String> {
        let mut out = BTreeSet::new();
        let mut total = Vec::new();
        let mut weights = BTreeMap::new();
        let mut titles = BTreeSet::new();
        self.visit_probe(probe, |_, key, entry| {
            if morphology.is_none_or(|forms| forms.contains(&crate::db::decode(key))) {
                for (oid, frequency) in postings(entry)? {
                    // Statistics cover the SQL scope, independently of
                    // the progressively narrowed intersection in restrict.
                    if morphology.is_some()
                        && statistics_ids.is_none_or(|ids| {
                            !ids.is_empty()
                                && oid >= ids[0]
                                && oid <= ids[ids.len() - 1]
                                && ids.binary_search(&oid).is_ok()
                        })
                    {
                        total.push(oid);
                        if total.len() > 8_000_000 {
                            return Err("word statistics budget exceeded".into());
                        }
                    }
                    if restrict.map_or(true, |r| r.contains(&oid)) {
                        out.insert(oid);
                        if frequency != 65535 {
                            // Generated forms of a term absent from SPL share its weight.
                            let boost = exact.is_some_and(|w| w.is_empty() || w == key);
                            let (weight, title) = posting_weight(frequency, boost);
                            if title {
                                titles.insert(oid);
                            }
                            *weights.entry(oid).or_default() += weight;
                        }
                        if out.len() > limit {
                            return Err(format!(
                                "context candidate limit ({limit}); narrow the search"
                            ));
                        }
                    }
                }
            }
            Ok(())
        })?;
        total.sort_unstable();
        total.dedup();
        for id in titles {
            if let Some(weight) = weights.get_mut(&id) {
                *weight *= 4;
            }
        }
        Ok((out.into_iter().collect(), total, weights))
    }

    pub(in crate::db) fn word_index_root(&self) -> Result<Option<u32>, String> {
        Ok(self.index_root((0xffff, 2), "word")?.filter(|&r| r != 0))
    }

    /// A range seek over the stored dictionary. CONTAINS and FREETEXT share
    /// the traversal, but only the latter computes frequencies and ranks.
    pub(in crate::db) fn visit_word_entries(
        &mut self,
        word: &[u8],
        prefix: bool,
        visit: impl FnMut(&mut Self, &[u8], &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        self.visit_probe(Probe::Word(word, prefix), visit)
    }

    fn visit_probe(
        &mut self,
        probe: Probe<'_>,
        mut visit: impl FnMut(&mut Self, &[u8], &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(root) = self.word_index_root()? {
            self.walk_words(root, probe, 0, self.bytes, &mut HashSet::new(), &mut visit)?;
        }
        Ok(())
    }
    fn walk_words(
        &mut self,
        id: u32,
        probe: Probe<'_>,
        depth: usize,
        initial: u64,
        seen: &mut HashSet<u32>,
        visit: &mut impl FnMut(&mut Self, &[u8], &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        crate::execution::check()?;
        if depth >= 32 || seen.len() >= 16384 || !seen.insert(id) {
            return Err("word index depth/node budget/cycle".into());
        }
        let b = self.block(id, b'L', 65000)?;
        if self.bytes - initial > 64 * 1024 * 1024 {
            return Err("word index byte budget exceeded".into());
        }
        if b.len() < 7 || u16at(&b, 0) != 2 || u16at(&b, 2) != 65535 {
            return Err("not a word index node".into());
        }
        let count = u16at(&b, 4) as usize;
        let branch = b[6] != 0;
        let base = 7 + count * 2;
        if base > b.len() {
            return Err("truncated word offset table".into());
        }
        let mut previous = 0;
        let mut lower: Option<(&[u8], u32)> = None;
        for i in 0..count {
            let end = u16at(&b, 7 + 2 * i) as usize;
            let start = previous + if branch { 4 } else { 0 };
            if end < start || base + end > b.len() {
                return Err("invalid word entry bounds".into());
            }
            let entry = &b[base + start..base + end];
            let k = key(entry)?;
            if lower.is_some_and(|lo| lo >= k) {
                return Err("unordered word index".into());
            }
            if branch && probe.child(lower, Some(k)) {
                let child = u32at(&b, base + previous);
                if child == 0 {
                    return Err("null word child".into());
                }
                self.walk_words(child, probe, depth + 1, initial, seen, visit)?;
            }
            if probe.matches(k) {
                visit(self, k.0, entry)?;
            }
            previous = end;
            lower = Some(k);
        }
        if branch && probe.child(lower, None) {
            if base + previous + 4 > b.len() {
                return Err("truncated final word child".into());
            }
            let child = u32at(&b, base + previous);
            if child == 0 {
                return Err("null word child".into());
            }
            self.walk_words(child, probe, depth + 1, initial, seen, visit)?;
        }
        Ok(())
    }
}
