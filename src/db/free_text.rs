//! Natural-language query terms and transparent relevance scoring.
//! Word families come from the original kodeks.spl dictionary.
//! Integer normalization follows the native engine; index scoring is in word_index/context.
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct ResultData {
    pub ranks: BTreeMap<u32, u32>,
    pub statistics: Vec<(String, u64)>,
}

pub(super) const MIN_HITS: usize = 5;

pub(super) fn rarity(count: u64) -> u32 {
    if count == 0 {
        0
    } else {
        31u32.saturating_sub(u64::BITS - count.leading_zeros())
    }
}

// The order of ties matters. Interchanging a pair as soon as it is out
// of order can move a tied entry behind a later one (e.g. 5, 5, 4).
fn exchange_sort<T>(items: &mut [T], key: impl Fn(&T) -> u64) {
    for i in 0..items.len() {
        for j in i + 1..items.len() {
            if key(&items[i]) > key(&items[j]) {
                items.swap(i, j);
            }
        }
    }
}

type Scores = BTreeMap<u32, u32>;
type Group = Vec<(u32, u32)>;

fn intersection(words: &[usize], postings: &[Scores]) -> Result<Group, String> {
    let smallest = *words.iter().min_by_key(|&&i| postings[i].len()).unwrap();
    let mut group = Vec::new();
    'doc: for (n, (&id, &first)) in postings[smallest].iter().enumerate() {
        if n % 4096 == 0 {
            crate::execution::check()?;
        }
        let mut score = first;
        for &i in words {
            if i != smallest {
                let Some(&v) = postings[i].get(&id) else {
                    continue 'doc;
                };
                score = score.saturating_add(v);
            }
        }
        group.push((id, score));
    }
    Ok(group)
}

// A level contains the first k terms and variants replacing exactly one
// position with a later term in document frequency order.
// Stopping candidate generation (>5) and selecting groups (>=5) use
// different boundaries. At exactly five the next group can sort earlier.
fn select_groups(postings: &[Scores], rarity: &[u32]) -> Result<Vec<Group>, String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut groups = Vec::new();
    let n = postings.len();
    let mut words = (0..n).collect::<Vec<_>>();
    for k in (1..=n).rev() {
        crate::execution::check()?;
        let start = groups.len();
        let mut push = |words: &[usize]| -> Result<bool, String> {
            let g = intersection(words, postings)?;
            if !g.is_empty() {
                for &(id, _) in &g {
                    seen.insert(id);
                    if seen.len() > MIN_HITS {
                        break;
                    }
                }
                groups.push(g);
            }
            Ok(seen.len() > MIN_HITS)
        };
        if !push(&words[..k])? {
            'variants: for i in (0..k).rev() {
                for t in k..n {
                    if rarity[i] / 2 >= rarity[t] {
                        continue;
                    }
                    words[i] = t;
                    let enough = push(&words[..k])?;
                    words[i] = i;
                    if enough {
                        break 'variants;
                    }
                }
            }
        }
        // Levels are already ordered by decreasing number of terms.
        exchange_sort(&mut groups[start..], |g| g.len() as u64);
        if seen.len() >= MIN_HITS {
            break;
        }
    }
    Ok(groups)
}

/// Expand only a sparse result. A hit can contribute to several groups.
/// Collect contributions first, propagate link weights once, then use
/// the lower-priority groups to separate the score ranges.
pub(super) fn widen(
    result: &mut ResultData,
    mut read: impl FnMut(&str, Option<&std::collections::BTreeSet<u32>>) -> Result<Scores, String>,
    links: impl FnOnce(&mut ResultData) -> Result<(), String>,
) -> Result<(), String> {
    exchange_sort(&mut result.statistics, |item| item.1);
    let terms = result
        .statistics
        .iter()
        .filter(|(_, count)| *count != 0)
        .collect::<Vec<_>>();
    let weights = terms.iter().map(|t| rarity(t.1)).collect::<Vec<_>>();
    let mut union = std::collections::BTreeSet::new();
    let mut postings = Vec::with_capacity(terms.len());
    let mut total = 0usize;
    for (i, (word, _)) in terms.iter().enumerate() {
        crate::execution::check()?;
        // Every combination with k >= 2 includes one of the first two
        // terms. Once their singletons alone exceed five, a later singleton
        // won't be reached. A term outside the rarity range cannot be
        // substituted for the first term in a singleton either.
        let skip_single = i > 0 && weights[0] / 2 >= weights[i];
        let narrow =
            (i >= 2 || (i == 1 && terms.len() == 2)) && (union.len() > MIN_HITS || skip_single);
        let scores = read(word, narrow.then_some(&union))?;
        total += scores.len();
        if total > 4_000_000 {
            return Err("FREETEXT posting budget exceeded; narrow the search".into());
        }
        if i < 2 {
            union.extend(scores.keys().copied());
        }
        postings.push(scores);
    }
    drop(union);
    let mut groups = select_groups(&postings, &weights)?;
    drop(postings);
    result.ranks.clear();
    for (i, group) in groups.iter().enumerate() {
        for (n, &(id, score)) in group.iter().enumerate() {
            if n % 4096 == 0 {
                crate::execution::check()?;
            }
            let rank = result.ranks.entry(id).or_default();
            *rank = rank.wrapping_add(score);
        }
        if result.ranks.len() >= MIN_HITS {
            groups.truncate(i + 1);
            break;
        }
    }
    links(result)?;
    // The accumulator is a 32-bit unsigned value. A document can be
    // revisited in many groups even for a short query with inflected
    // forms. Saturation would collapse distinct results into ties.
    let mut carry = 0u32;
    for group in groups.iter().rev() {
        crate::execution::check()?;
        let low = group.iter().map(|(id, _)| result.ranks[id]).min().unwrap();
        let shift = if carry > low {
            (carry - low).wrapping_add(1)
        } else {
            0
        };
        carry = 0;
        for (n, (id, _)) in group.iter().enumerate() {
            if n % 4096 == 0 {
                crate::execution::check()?;
            }
            let rank = result.ranks.get_mut(id).unwrap();
            let contribution = rank.wrapping_add(shift);
            carry = carry.max(contribution);
            *rank = rank.wrapping_add(contribution);
        }
    }
    Ok(())
}

/// integer min/max scaling, lower bound 1.
pub fn normalize(ranks: &mut BTreeMap<u32, u32>) {
    let minimum = ranks.values().copied().min().unwrap_or(0);
    let maximum = ranks.values().copied().max().unwrap_or(0);
    for rank in ranks.values_mut() {
        let mut range = maximum - minimum;
        let mut delta = *rank - minimum;
        if range == 0 {
            *rank = 100;
            continue;
        }
        while range > 0xffffe {
            range >>= 1;
            delta >>= 1;
        }
        *rank = (delta * 100 / range).max(1);
    }
}

pub fn terms(text: &str) -> Result<Vec<String>, String> {
    if text.len() > 8192 {
        return Err("FREETEXT query size limit".into());
    }
    // Keep input order until the term frequencies have been resolved.
    let mut terms = Vec::new();
    for word in super::text_query::words(text) {
        let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(&word);
        if bad || bytes.len() > 32 {
            return Err("FREETEXT word encoding/length".into());
        }
        if [
            "И", "В", "ВО", "НА", "С", "СО", "К", "КО", "О", "ОБ", "ОТ", "ПО", "ДО", "ИЗ", "ЗА",
            "ДЛЯ", "НЕ", "А", "НО", "ИЛИ",
        ]
        .contains(&word.as_str())
        {
            continue;
        }
        // A repeated word has its own position in the combinations.
        terms.push(word);
        if terms.len() > 64 {
            return Err("FREETEXT word count limit".into());
        }
    }
    if terms.is_empty() {
        return Err("FREETEXT requires searchable words".into());
    }
    Ok(terms)
}
