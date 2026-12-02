//! KS SField annotations and native single-byte string ordering.
use super::{Fault, Value};
use std::cmp::Ordering;

pub(super) fn has_field(a: &Value, b: &Value) -> bool {
    matches!(a, Value::StoredField(_) | Value::WritableField(_))
        || matches!(b, Value::StoredField(_) | Value::WritableField(_))
}
pub(super) fn scalar(v: &Value) -> bool {
    matches!(v, Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_))
}
pub(super) fn text(v: &Value) -> Result<String, Fault> {
    match v {
        Value::WritableField(f) => Ok(f.snapshot()?.display),
        _ => Ok(v.text()),
    }
}

// The installed KS engine orders CP1251 bytes, not UTF-8 bytes/Unicode scalar
// values. Most court names use ASCII and the contiguous Cyrillic range; do
// not allocate an encoded copy for every comparison in a sort callback.
fn weight(c: char) -> u32 {
    match c {
        '\0'..='\u{7f}' => c as u32,
        'А'..='я' => c as u32 - 'А' as u32 + 0xc0,
        _ => {
            const SPECIAL: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u{fffd}™љ›њќћџ\u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї°±Ііґµ¶·ё№є»јЅѕї";
            SPECIAL.chars().position(|x| x == c && c != '\u{fffd}')
                .map_or(0x100 + c as u32, |i| 0x80 + i as u32)
        }
    }
}
pub(super) fn cmp(a: &str, b: &str) -> Ordering {
    a.chars().map(weight).cmp(b.chars().map(weight))
}
pub(super) fn test(op: &str, a: &str, b: &str) -> bool {
    match op {
        "==" => a == b,
        "!=" => a != b,
        "<" => cmp(a, b).is_lt(),
        ">" => cmp(a, b).is_gt(),
        "<=" => !cmp(a, b).is_gt(),
        ">=" => !cmp(a, b).is_lt(),
        _ => unreachable!("comparison operator"),
    }
}

#[cfg(test)]
#[path = "field_comparison_tests.rs"]
mod tests;
