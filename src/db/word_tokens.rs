//! CP1251 dictionary words shared by DB40 indexing and CONTAINS.
//! Title and text use different numeric and stop-word rules.
use std::collections::BTreeSet;

fn uppercase() -> &'static [u8; 256] {
    // DB40 keys use a single-byte uppercase table. Unicode case conversion
    // alone is not equivalent: e.g. CP1251 0xb5 (micro sign) uppercases to a
    // Greek letter absent from CP1251. Encoding that result inserts an HTML
    // numeric reference and changes both words and their frequencies.
    static UPPER: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    UPPER.get_or_init(|| {
        std::array::from_fn(|n| {
            let byte = n as u8;
            let text = super::decode(&[byte]).to_uppercase();
            let (encoded, _, errors) = encoding_rs::WINDOWS_1251.encode(&text);
            if !errors && encoded.len() == 1 {
                encoded[0]
            } else {
                byte
            }
        })
    })
}
pub(super) fn is_text_key(bytes: &[u8]) -> bool {
    let upper = uppercase();
    bytes.iter().all(|&byte| upper[byte as usize] == byte)
}

pub(crate) fn text_key(bytes: &[u8]) -> Vec<u8> {
    let upper = uppercase();
    bytes.iter().map(|b| upper[*b as usize]).collect()
}

/// Compare a type 2 value against a SQL literal using the same single-byte
/// collation as the DB40 key. Prepare the right side once for index scans.
pub(crate) fn compare_text_to(literal: &str) -> impl Fn(&[u8]) -> std::cmp::Ordering + '_ {
    let upper = uppercase();
    let (bytes, _, errors) = encoding_rs::WINDOWS_1251.encode(literal);
    move |value| {
        if errors {
            // A non-DB40 literal must not compare equal to an HTML numeric escape.
            return super::decode(value)
                .to_lowercase()
                .cmp(&literal.to_lowercase());
        }
        let fold = |byte: &u8| upper[*byte as usize];
        value.iter().map(fold).cmp(bytes.iter().map(fold))
    }
}

/// Cheap necessary condition for a literal prefix of a DB40 token.
/// Match anywhere (also after punctuation), skipping inline formatting
/// exactly as the indexer does. Never use this as a final match.
pub(super) fn may_contain(bytes: &[u8], key: &[u8]) -> bool {
    let Some((&first, rest)) = key.split_first() else {
        return true;
    };
    let upper = uppercase();
    for (i, &ch) in bytes.iter().enumerate() {
        if upper[ch as usize] == first
            && bytes[i + 1..]
                .iter()
                .filter(|&&b| !matches!(b, 0 | 1 | 4 | 5))
                .take(rest.len())
                .map(|&b| upper[b as usize])
                .eq(rest.iter().copied())
        {
            return true;
        }
    }
    false
}

pub(super) fn punctuation(b: u8) -> bool {
    b"'\".,:;!?~)([]/\\-^%{}=*&#$+<>|".contains(&b)
        || b == 16
        || (127..=191).contains(&b) && b != 185
}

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
pub(super) fn nonlexical(word: &[u8]) -> bool {
    word.iter()
        .any(|b| b.is_ascii_digit() || b"/\\-".contains(b))
}

/// Stop as soon as the visitor succeeds. Index writers always return false
/// so the order and multiplicity of the stored postings are preserved.
pub(super) fn any(
    bytes: &[u8],
    title: bool,
    legacy_unicode: bool,
    mut visit: impl FnMut(&[u8]) -> bool,
) -> bool {
    let upper = uppercase();
    for raw in bytes.split(|b| b"_\t\n\r \x07\xa0".contains(b)) {
        // Formatting bytes inside a token are zero-width. The limit applies
        // after their removal, without copying or decoding the whole field.
        let mut buf = [0u8; 31];
        let mut n = 0;
        for &b in raw {
            if matches!(b, 0 | 1 | 4 | 5) {
                continue;
            }
            buf[n] = if legacy_unicode { b } else { upper[b as usize] };
            n += 1;
            if n == buf.len() {
                break;
            }
        }
        if n == 0 {
            continue;
        }
        let legacy;
        let token = if legacy_unicode {
            // Recognize only the exact profile emitted before the CP1251
            // uppercase fix, so a repeat import can repair that old index.
            legacy = encoding_rs::WINDOWS_1251
                .encode(&super::decode(&buf[..n]).to_uppercase())
                .0
                .into_owned();
            legacy.as_slice()
        } else {
            &buf[..n]
        };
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
                return false;
            }
            visit(word)
        };
        if emit(token) {
            return true;
        }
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
                    if emit(&token[(bounds[start] + 1) as usize..bounds[end] as usize]) {
                        return true;
                    }
                }
            }
        }
    }
    false
}
