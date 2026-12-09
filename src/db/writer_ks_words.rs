//! Native source-text postings for executable KOD records. Text fields are
//! indexed even when their schema has no full-text flag. Bytecode is not text.
use super::*;

fn stop(word: &[u8]) -> bool {
    static WORDS: std::sync::OnceLock<BTreeSet<Vec<u8>>> = std::sync::OnceLock::new();
    WORDS
        .get_or_init(|| {
            include_str!("ks_index_stopwords.txt")
                .lines()
                .map(|s| encoding_rs::WINDOWS_1251.encode(s).0.into_owned())
                .collect()
        })
        .contains(word)
}
fn nonlexical(word: &[u8]) -> bool {
    word.iter()
        .any(|b| b.is_ascii_digit() || b"/\\-".contains(b))
}
fn tokens(bytes: &[u8], title: bool, legacy_unicode: bool, mut add: impl FnMut(Vec<u8>)) {
    let cleaned = bytes
        .iter()
        .copied()
        .filter(|b| !matches!(b, 0 | 1 | 4 | 5))
        .collect::<Vec<_>>();
    for token in cleaned.split(|b| b"_\t\n\r \x07\xa0".contains(b)) {
        let token = &token[..token.len().min(31)];
        let token = if legacy_unicode {
            // Recognize only the exact profile emitted before the CP1251
            // uppercase fix, so a repeat import can repair that old index.
            encoding_rs::WINDOWS_1251.encode(&crate::db::decode(token).to_uppercase()).0.into_owned()
        } else { text_key(token) };
        let start = token
            .iter()
            .position(|b| !punctuation(*b))
            .unwrap_or(token.len());
        let end = token
            .iter()
            .rposition(|b| !punctuation(*b))
            .map_or(start, |p| p + 1);
        let token = &token[start..end];
        let mut emit = |word: &[u8]| {
            if word.is_empty()
                || punctuation(word[0])
                || punctuation(*word.last().unwrap())
                || stop(word)
                || title && (word.len() < 2 || nonlexical(word))
            {
                return;
            }
            add(word.to_vec());
        };
        emit(token);
        // The whole token is emitted once separately, then again as a window
        // when there is internal punctuation. These counts affect ranking.
        if token.iter().any(|b| punctuation(*b)) {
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
                    emit(&token[(bounds[start] + 1) as usize..bounds[end] as usize]);
                }
            }
        }
    }
}
pub(super) fn profile(record: &Record) -> BTreeMap<Vec<u8>, u32> {
    build_profile(record, false)
}
pub(super) fn legacy_unicode_profile(record: &Record) -> BTreeMap<Vec<u8>, u32> {
    build_profile(record, true)
}
fn build_profile(record: &Record, legacy_unicode: bool) -> BTreeMap<Vec<u8>, u32> {
    let mut titles = BTreeMap::<Vec<u8>, u64>::new();
    let mut body = BTreeMap::<Vec<u8>, u64>::new();
    for field in record.fields.iter() {
        match &field.value {
            Value::String(s) if field.id == 1 && field.wire_type == 2 => {
                tokens(s, true, legacy_unicode, |w| *titles.entry(w).or_default() += 1)
            }
            Value::Text(s) | Value::TextWithMetadata { data: s, .. } if field.wire_type == 4 => {
                tokens(s, false, legacy_unicode, |w| *body.entry(w).or_default() += 1)
            }
            _ => {}
        }
    }
    let maximum = body
        .iter()
        .map(|(w, n)| n + titles.get(w).copied().unwrap_or(0))
        .max()
        .unwrap_or(1);
    // Native normalization also counts words occurring only in the title.
    // Keep the former denominator when recognizing a legacy profile.
    let maximum = if legacy_unicode { maximum } else {
        maximum.max(titles.values().copied().max().unwrap_or(1))
    };
    let mut out = BTreeMap::new();
    for (word, count) in body {
        let title = titles.get(&word).copied().unwrap_or(0);
        let frequency = if nonlexical(&word) {
            255
        } else {
            (((count + title) * 255 / maximum).max(1) as u32) | if title > 0 { 0x200 } else { 0 }
        };
        out.insert(word, frequency);
    }
    for word in titles.into_keys() {
        out.entry(word).or_insert(0x600);
    }
    out
}
