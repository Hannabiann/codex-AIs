//! Native source-text postings for executable KOD records. Text fields are
//! indexed even when their schema has no full-text flag. Bytecode is not text.
use super::*;

use crate::db::word_tokens::{self, nonlexical};

fn tokens(bytes: &[u8], title: bool, legacy_unicode: bool, mut add: impl FnMut(Vec<u8>)) {
    word_tokens::any(bytes, title, legacy_unicode, |word| {
        add(word.to_vec());
        false
    });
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
