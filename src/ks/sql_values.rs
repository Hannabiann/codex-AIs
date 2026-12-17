//! JDBC scalar conversions verified against the native KS ResultSet.
use super::{runtime::decimal::Decimal, host::api_error};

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

pub(super) fn decimal(text: &str) -> Result<[u8; 34], String> {
    // SQL's conversion is stricter than the KS LongDouble constructor:
    // whitespace/trailing characters are errors; scientific notation is valid.
    if text.is_empty() { return Ok(Decimal::parse("")?.to_native()); }
    let invalid = || api_error(102, "");
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(i) => {
            let e = &text[i + 1..];
            let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) { return Err(invalid()); }
            (&text[..i], e.parse::<i32>().map_err(|_| "SQL LongDouble exponent outside supported precision")?)
        }
        None => (text, 0),
    };
    let unsigned = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
    let mut points = 0;
    let mut digits = 0;
    for b in unsigned.bytes() {
        if b.is_ascii_digit() { digits += 1; }
        else if b == b'.' { points += 1; }
        else { return Err(invalid()); }
    }
    if digits == 0 || points > 1 { return Err(invalid()); }
    let scale = unsigned.find('.').map_or(0, |p| unsigned.len() - p - 1) as i64 - i64::from(exponent);
    // Do not turn an implementation precision limit into a native syntax error.
    if !(-38..=28).contains(&scale) { return Err("SQL LongDouble outside supported precision".into()); }
    let mut expanded = unsigned.replace('.', "");
    if scale < 0 { expanded.extend(std::iter::repeat_n('0', -scale as usize)); }
    else if scale > 0 {
        let scale = scale as usize;
        if expanded.len() <= scale { expanded = "0".repeat(scale + 1 - expanded.len()) + &expanded; }
        expanded.insert(expanded.len() - scale, '.');
    }
    if mantissa.starts_with('-') { expanded.insert(0, '-'); }
    Ok(Decimal::parse(&expanded)?.to_native())
}
