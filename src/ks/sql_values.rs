//! JDBC scalar conversions verified against the native KS ResultSet.
use super::{runtime::decimal::SqlNumber, host::api_error};

pub(super) fn conversion(target: &str) -> String {
    api_error(668, &format!("Ошибка выполнения SQL 22018 \nНевозможное преобразование: {target}"))
}

/// JDBC uses the stored binary significand, including its two's-complement
/// bit pattern for negative numbers. It reads the first 0..=33 integer bits,
/// adds the next bit for rounding, and exposes the low DWORD to KS. This
/// differs from printing the decimal with zero fractional digits.
pub(super) fn long_double_integer(raw: &[u8; 34]) -> u32 {
    // Pairs of consecutive bytes are swapped in both components on disk.
    let exponent = i64::from_be_bytes([
        raw[27], raw[27], raw[26], raw[29], raw[28], raw[31], raw[30], raw[32],
    ]);
    let bits = exponent.clamp(0, 33) as u32;
    let prefix = u64::from_be_bytes([raw[0], raw[3], raw[2], raw[5], raw[4], 0, 0, 0]);
    let rounded = ((prefix >> (63 - bits)) + 1) >> 1;
    rounded as u32
}

pub(super) fn integer(text: &str) -> u32 {
    // Native strtol: decimal prefix, signed 32-bit saturation, then exposed
    // as an unsigned number by getInt. Array access does not convert strings.
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (digits, negative) = if let Some(s) = text.strip_prefix('-') {
        (s, true)
    } else { (text.strip_prefix('+').unwrap_or(text), false) };
    let limit = i32::MAX as u32 + u32::from(negative);
    let mut value = 0u32;
    for byte in digits.bytes().take_while(u8::is_ascii_digit) {
        value = value.saturating_mul(10).saturating_add((byte - b'0') as u32).min(limit);
    }
    if negative { value.wrapping_neg() } else { value }
}

pub(super) fn decimal(text: &str) -> Result<SqlNumber, String> {
    SqlNumber::from_string(text).map_err(|_| api_error(102, ""))
}
