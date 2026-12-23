//! Arithmetic on projected JDBC values. Keep the 192-bit fraction between
//! operations and before getters. Conversion to a report Decimal here loses
//! the low bits of the field and changes subsequent cancellation and rounding.
use super::super::Decimal;
use super::{display_parts, unpack, Fixed};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SqlNumber {
    fraction: Fixed,
    exponent: i32,
}

// Add one to ASCII decimal digits. Return false for a carry into
// the preceding field, including an empty fractional part.
fn carry_digit(s: &mut [u8]) -> bool {
    for d in s.iter_mut().rev() {
        if *d != b'9' {
            *d += 1;
            return true;
        }
        *d = b'0';
    }
    false
}

impl SqlNumber {
    const LIMIT: i32 = 1 << 26;

    fn bounded(fraction: Fixed, exponent: i32) -> Option<Self> {
        (exponent.unsigned_abs() <= Self::LIMIT as u32).then_some(Self { fraction, exponent })
    }

    const ZERO: Self = Self {
        fraction: Fixed::ZERO,
        exponent: 0,
    };

    pub(crate) fn is_zero(self) -> bool {
        self.fraction.limbs[..3] == [0; 3]
    }

    pub(crate) fn from_decimal(d: Decimal) -> Result<Self, String> {
        Self::from_native(&d.to_native())
    }
    // String-valued JDBC columns and the KS constructor use the same
    // converter. It accepts leading spaces before and after a sign,
    // whereas a space after a digit is part of the number and invalid.
    pub(crate) fn from_string(text: &str) -> Result<Self, String> {
        if text.len() > 255 || !text.is_ascii() {
            return Err("invalid LongDouble".into());
        }
        if !crate::settings::kodweb_sql() {
            let text = text.trim();
            return if text.is_empty() { Ok(Self::ZERO) } else { Self::parse(text) };
        }
        let text = text.trim_start_matches(' ');
        let body = text.strip_prefix(['-', '+']).unwrap_or(text);
        let digits = body.trim_start_matches(' ');
        let (m, exponent) = digits.split_at(digits.find(['e', 'E']).unwrap_or(digits.len()));
        if !m.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return Err("invalid LongDouble".into());
        }
        if m.is_empty() || m == "." {
            return Ok(Self::ZERO);
        }
        if let Some((prefix, tail)) = m.rsplit_once('.') {
            // The last point resets the count of fractional digits.
            if prefix.contains('.') {
                let sign = if text.starts_with('-') { "-" } else { "" };
                let whole = prefix.replace('.', "");
                return Self::parse(&format!("{sign}{whole}.{tail}{exponent}"));
            }
        }
        if body.len() != digits.len() && text.starts_with('-') {
            return Self::parse(&format!("-{digits}"));
        }
        Self::parse(if body.len() == digits.len() { text } else { digits })
    }

    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        if crate::settings::kodweb_sql() {
            if let Some(literal) = Self::literal(text) {
                return Ok(literal);
            }
        }
        let text = if let Some((m, e)) = text.split_once(['e', 'E']) {
            if crate::settings::kodweb_sql() && matches!(e, "" | "+" | "-") {
                m
            } else {
                text
            }
        } else {
            text
        };
        if let Ok(d) = Decimal::parse(text) {
            return Self::from_decimal(d);
        }
        Self::wide(text).ok_or_else(|| "SQL LongDouble outside supported precision".into())
    }

    // A literal is converted before the 24-byte arithmetic starts. Retain
    // all six guard bytes: a carry after normalizing can leave a negative
    // sign byte followed by an all-zero significand. The getters and the
    // arithmetic operators handle that representation differently.
    fn literal(text: &str) -> Option<Self> {
        let bare = text.strip_prefix(['-', '+']).unwrap_or(text);
        let (mantissa, exponent) = match bare.split_once(['e', 'E']) {
            Some((m, e)) => (m, Self::read_exponent(e)?),
            None => (bare, 0),
        };
        let (whole, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if whole.is_empty() && frac.is_empty() {
            return None;
        }
        let zeroes = frac.bytes().rev().chain(whole.bytes().rev())
            .take_while(|&b| b == b'0').count();
        let power = i64::from(exponent) - frac.len() as i64 + zeroes as i64;
        let power = i32::try_from(power).ok()?;
        // This bound also keeps exponent addition, subtraction and alignment
        // checked without allocating a buffer proportional to the exponent.
        if power.unsigned_abs() > Self::LIMIT as u32 {
            return None;
        }
        let count = whole.len() + frac.len() - zeroes;
        let digits = whole.bytes().chain(frac.bytes()).take(count);
        let (mut m, bits) = if count <= 72 {
            // 10^72 fits in 240 bits.
            let mut value = Fixed::ZERO;
            for byte in digits {
                if !byte.is_ascii_digit() { return None; }
                value = value.times(10).add(Fixed::UNIT.times(i32::from(byte - b'0')));
            }
            let bits = Self::bit_count(value).max(1);
            (value.shl((240 - bits) as u32), bits)
        } else {
            Self::leading_digits(digits, count)?
        };
        let mut binary = bits;
        if power != 0 {
            // log2(10) in Q88. Division truncates toward zero.
            let k = ((i128::from(power) * 0x35269e12f346e2bf924afdc) / (1i128 << 88)) as i32;
            let k = k + i32::from(k >= 0);
            binary += k;
            if m != Fixed::ZERO {
                m = m.mul_at::<48>(Self::decimal_factor(power, k));
            }
        }
        if m == Fixed::ZERO {
            return Self::bounded(m, binary);
        }
        let shift = 240 - Self::bit_count(m);
        m = m.shl(shift as u32);
        binary -= shift;
        // Round signed data toward +infinity at the half-ulp boundary.
        let negative = text.starts_with('-');
        let rounded = m.add(Fixed::positive([(1 << 47) - u64::from(negative), 0, 0, 0])).shr(48);
        m = Fixed::signed(rounded.limbs, negative);
        if !negative && m == Fixed::ONE {
            m = m.shr(1);
            binary += 1;
        }
        Self::bounded(m, binary)
    }

    // A decimal with more than 72 significant digits can fill more than
    // 30 bytes. Compute its high bytes and binary scale before applying
    // the decimal exponent. Keep the extra integer local to this slow path.
    fn leading_digits(digits: impl Iterator<Item = u8>, count: usize) -> Option<(Fixed, i32)> {
        if count > 255 { return None; }
        let mut bytes = [0u8; 106]; // 255 decimal digits require at most 848 bits.
        let mut used = 0;
        for byte in digits {
            if !byte.is_ascii_digit() { return None; }
            let mut carry = u16::from(byte - b'0');
            for digit in &mut bytes[..used] {
                let full = u16::from(*digit) * 10 + carry;
                *digit = full as u8;
                carry = full >> 8;
            }
            if carry != 0 {
                *bytes.get_mut(used)? = carry as u8;
                used += 1;
            }
        }
        if used == 0 { return Some((Fixed::ZERO, 1)); }
        let drop = used.saturating_sub(30);
        let mut m = Fixed::ZERO;
        for (i, &byte) in bytes[drop..used].iter().enumerate() {
            m.limbs[i / 8] |= u64::from(byte) << ((i % 8) * 8);
        }
        let top = Self::bit_count(m);
        let bits = top + 8 * drop as i32;
        // After discarding whole low bytes the original converter
        // preserves the partial top byte and the original bit count.
        // In exact mode align the high bit in all cases.
        if drop == 0 || !crate::settings::kodweb_sql() {
            m = m.shl((240 - top) as u32);
        }
        Some((m, bits))
    }

    fn bit_count(value: Fixed) -> i32 {
        value.limbs.iter().rposition(|&v| v != 0).map_or(0, |top| {
            64 * (top as i32 + 1) - value.limbs[top].leading_zeros() as i32
        })
    }

    // Compute 10^power / 2^binary, always in (1/2, 1). Scale the two
    // logarithms together so cancellation retains all 240 significant bits.
    fn decimal_factor(power: i32, binary: i32) -> Fixed {
        // The normalized binary exponent is determined by the decimal
        // power alone. SQL totals and currency literals reuse a small
        // range of scales. Never grow this cache with user input.
        static FACTORS: [OnceLock<Fixed>; 65] = [const { OnceLock::new() }; 65];
        let compute = || Self::compute_factor(power, binary);
        match FACTORS.get((power + 32) as usize) {
            Some(entry) => *entry.get_or_init(compute),
            None => compute(),
        }
    }

    fn compute_factor(power: i32, binary: i32) -> Fixed {
        // ln(2)/4 and ln(10)/4 rounded to 240 fractional bits.
        const LN2: Fixed = Fixed::positive([
            0x2d8b628345d6e2eb, 0xbdabd03cd0c99ca6, 0xde6af278ece600fc, 0x2c5c85fdf473,
        ]);
        const LN10: Fixed = Fixed::positive([
            0xf90e83c61e8201f0, 0x0a28e28fecf9da5d, 0xac16ea56d62b82d3, 0x935d8dddaaa8,
        ]);
        let shift = 240 - (32 - binary.unsigned_abs().leading_zeros());
        let a = Fixed::UNIT.times(power).shl(shift).mul_at::<48>(LN10);
        let b = Fixed::UNIT.times(binary).shl(shift).mul_at::<48>(LN2);
        a.add(b.neg()).shl(242 - shift).exp::<48>()
    }

    fn read_exponent(e: &str) -> Option<i32> {
        if matches!(e, "" | "+" | "-") {
            return Some(0);
        }
        if let Ok(n) = e.parse() {
            return Some(n);
        }
        // SQL's scanner accepts repeated markers. For this input the
        // digit converter takes the low bit and halves the remaining
        // byte string. Limit work to the supported integer width.
        let body = e.strip_prefix(['-', '+']).unwrap_or(e);
        if body.len() > 255 || !body.bytes().all(|c| matches!(c, b'0'..=b'9' | b'e' | b'E' | b'+' | b'-')) {
            return None;
        }
        let mut digits = body.as_bytes().to_vec();
        let mut n = 0;
        for bit in 0..31 {
            let mut carry = 0;
            for d in &mut digits {
                let v = d.wrapping_sub(b'0' - 10 * carry);
                carry = v & 1;
                *d = b'0' + (v >> 1);
            }
            n |= i32::from(carry) << bit;
            if digits.iter().all(|&d| d == b'0') {
                return Some(if e.starts_with('-') { -n } else { n });
            }
        }
        None
    }

    // Convert longer constants without f64. The decimal point may be far
    // outside the mantissa (e.g. 1e-100). Repeated division of the integer
    // and doubling of the fraction give the normalized bits and a guard bit.
    fn wide(text: &str) -> Option<Self> {
        let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
        let (m, e) = match unsigned.split_once(['e', 'E']) {
            Some((m, e)) => (m, e.parse::<i32>().ok()?),
            None => (unsigned, 0),
        };
        let point = m.find('.').unwrap_or(m.len());
        let mut digits = Vec::new();
        for (i, b) in m.bytes().enumerate() {
            if i == point && b == b'.' {
                continue;
            }
            if !b.is_ascii_digit() {
                return None;
            }
            digits.push(b - b'0');
        }
        if digits.is_empty() {
            return None;
        }
        let Some(first) = digits.iter().position(|&d| d != 0) else {
            return Some(Self::ZERO);
        };
        let point = (point as i64) - (first as i64) + i64::from(e);
        // At point -154 the first set bit can fall beyond the 512
        // leading zeros handled by the digit-by-digit path below.
        if !(-153..=155).contains(&point) {
            // A well-formed, very large exponent must not require a
            // decimal buffer of that size. Retain the guard bits, then
            // normalize a possible signed carry in exact mode. The strict
            // exponent parser above still rejects repeated markers.
            let value = Self::literal(text)?;
            return Self::normalize(value.fraction, value.exponent);
        }
        let digits = &digits[first..];
        let whole = point.max(0) as usize;
        let mut integer = digits[..whole.min(digits.len())].to_vec();
        integer.resize(whole, 0);
        let mut bits = Vec::new();
        while integer.iter().any(|&d| d != 0) {
            let mut bit = 0;
            for d in &mut integer {
                let v = bit * 10 + *d;
                *d = v / 2;
                bit = v % 2;
            }
            bits.push(bit);
        }
        bits.reverse();
        let mut exponent = bits.len() as i32;
        if bits.len() < 193 {
            // At most 512 leading binary zeroes and 193 significant
            // bits are needed. Further decimal places cannot affect them.
            let mut tail = vec![0; (-point).max(0) as usize];
            if let Some(frac) = digits.get(whole..) {
                tail.extend_from_slice(&frac[..frac.len().min(706)]);
            }
            while bits.len() < 193 && !tail.is_empty() {
                let mut bit = 0;
                for d in tail.iter_mut().rev() {
                    let v = *d * 2 + bit;
                    *d = v % 10;
                    bit = v / 10;
                }
                while tail.last() == Some(&0) {
                    tail.pop();
                }
                if bits.is_empty() && bit == 0 {
                    exponent -= 1;
                    if exponent < -512 {
                        return None;
                    }
                } else {
                    bits.push(bit);
                }
            }
        }
        let mut value = Fixed::ZERO;
        for (i, &bit) in bits.iter().take(192).enumerate() {
            if bit != 0 {
                value.limbs[2 - i / 64] |= 1u64 << (63 - i % 64);
            }
        }
        if bits.get(192) == Some(&1) {
            value = value.add(Fixed::UNIT);
        }
        value.negative = text.starts_with('-');
        Self::normalize(value, exponent)
    }

    pub(crate) fn from_native(bytes: &[u8; 34]) -> Result<Self, String> {
        let (m, e) = unpack(bytes, Self::LIMIT)?;
        Self::normalize(m, e)
            .ok_or_else(|| "native LongDouble exponent exceeds supported precision".into())
    }

    fn normalize(mut m: Fixed, mut e: i32) -> Option<Self> {
        if m == Fixed::ZERO {
            return Some(Self::ZERO);
        }
        // The only possible extra integer bit is a carry from rounding.
        let bits = Self::bit_count(m);
        if bits > 192 {
            m = m.shr((bits - 192) as u32);
        } else if bits < 192 {
            m = m.shl((192 - bits) as u32);
        }
        e += bits - 192;
        Self::bounded(m, e)
    }

    pub(crate) fn to_native(self) -> [u8; 34] {
        if self.is_zero() {
            return [0; 34];
        }
        let mut bytes = [0; 25];
        for (dest, limb) in bytes[1..].rchunks_exact_mut(8).zip(self.fraction.limbs) {
            dest.copy_from_slice(&limb.to_be_bytes());
        }
        Decimal::pack_native(bytes, self.exponent as i64, self.fraction.negative)
    }

    fn align(self, exponent: i32) -> Fixed {
        let mut n = (exponent - self.exponent) as u32;
        let mut m = self.fraction;
        if m == Fixed::ONE {
            // Negating a sign-only mantissa produces the noncanonical
            // extension byte 01. The aligner copies whole extension bytes
            // and then shifts the remaining partial byte.
            let mut limbs = Fixed::ONE;
            for i in 1..=(n / 8).min(24) {
                limbs = limbs.add(Fixed::UNIT.shl(192 - 8 * i));
            }
            if n < 192 && !n.is_multiple_of(8) {
                limbs = limbs.add(Fixed::UNIT.shl(192 - n));
            }
            return limbs;
        }
        if n >= 192 {
            return if m.negative {
                Fixed::UNIT.neg()
            } else {
                Fixed::ZERO
            };
        }
        while n > 0 {
            let s = n.min(63);
            m = m.shr(s);
            n -= s;
        }
        m
    }

    fn quotient(a: Fixed, b: Fixed, native: bool) -> Option<Fixed> {
        let negative = a.negative != b.negative;
        let mut divisor = Fixed::positive(b.limbs);
        let mut remainder = Fixed::positive(a.limbs);
        if native {
            // The dividend shifts with its sign before division. The
            // normalized divisor shifts *after* taking its absolute value.
            // Its low bit therefore drops out of the remainder loop.
            remainder = Fixed::positive(a.shr(1).limbs);
            if a == Fixed::ONE || remainder.magnitude_cmp(divisor).is_ge() {
                return None;
            }
            divisor.limbs[0] &= !1;
        }
        let mut q = Fixed::ZERO;
        if remainder.magnitude_cmp(divisor).is_ge() {
            remainder = remainder.add(divisor.neg());
            q = Fixed::ONE;
        }
        for bit in (0..192).rev() {
            if remainder == Fixed::ZERO {
                break;
            }
            remainder = remainder.shl(1);
            if remainder.magnitude_cmp(divisor).is_ge() {
                remainder = remainder.add(divisor.neg());
                q.limbs[bit / 64] |= 1u64 << (bit % 64);
            }
        }
        if remainder.shl(1).magnitude_cmp(divisor).is_ge() {
            q = q.add(Fixed::UNIT);
        }
        Some(Fixed::signed(q.limbs, negative))
    }

    // Use decimal arithmetic only when *both* operands survive a round trip.
    // For example, 0.1 - 0.1 must cancel in exact mode. Blindly converting
    // every SQL value to a report total would lose digits of 1/3 or 1e-50.
    pub(crate) fn exact_decimal(self) -> Option<Decimal> {
        if self.is_zero() {
            return Decimal::parse("0").ok();
        }
        if !(-93..=127).contains(&self.exponent) {
            return None;
        }
        let d = Decimal::from_native(&self.to_native()).ok()?;
        (Self::from_decimal(d).ok()? == self).then_some(d)
    }

    fn exact_arithmetic(self, op: char, rhs: Self) -> Option<Self> {
        let a = self.exact_decimal()?;
        let b = rhs.exact_decimal()?;
        let d = match op {
            '+' | '-' => a.op(if op == '+' { "+" } else { "-" }, b).ok()?,
            '*' => Decimal {
                coefficient: a.coefficient.checked_mul(b.coefficient)?,
                scale: a.scale + b.scale,
            }.normalize(),
            '/' => {
                // Reduce the fraction first. Only a denominator consisting
                // of twos and fives has a finite decimal representation.
                let mut num = a.coefficient.checked_abs()?;
                let mut den = b.coefficient.checked_abs()?;
                if den == 0 {
                    return None;
                }
                let (mut x, mut y) = (num, den);
                while y != 0 {
                    (x, y) = (y, x % y);
                }
                num /= x;
                den /= x;
                let mut scale = a.scale as i32 - b.scale as i32;
                while den != 1 {
                    let factor = if den % 2 == 0 { 2 } else if den % 5 == 0 { 5 } else { return None };
                    num = num.checked_mul(10 / factor)?;
                    den /= factor;
                    scale += 1;
                }
                if scale < 0 {
                    num = num.checked_mul(10i128.checked_pow((-scale) as u32)?)?;
                    scale = 0;
                }
                let negative = (a.coefficient < 0) != (b.coefficient < 0);
                Decimal {
                    coefficient: if negative { -num } else { num },
                    scale: scale as u32,
                }.normalize()
            }
            _ => return None,
        };
        if d.scale > 28 || d.coefficient == i128::MIN {
            return None;
        }
        Self::from_decimal(d).ok()
    }

    pub(crate) fn arithmetic(self, op: char, mut rhs: Self) -> Option<Self> {
        let native = crate::settings::kodweb_sql();
        if !native {
            if let Some(result) = self.exact_arithmetic(op, rhs) {
                return Some(result);
            }
        }
        match op {
            '+' | '-' => {
                if op == '-' {
                    rhs.fraction = rhs.fraction.neg();
                }
                if self.fraction == Fixed::ZERO {
                    return Some(rhs);
                }
                if rhs.fraction == Fixed::ZERO {
                    return Some(self);
                }
                // Each operand is shifted separately to reserve a carry bit.
                // With an odd low bit, x + (-x) can therefore leave -1 ulp.
                let e = self.exponent.max(rhs.exponent) + i32::from(native);
                let sum = self.align(e).add(rhs.align(e));
                if native && sum.limbs[3] != 0 {
                    return if sum == Fixed::ONE.neg() { Self::bounded(sum, e) } else { None };
                }
                Self::normalize(sum, e)
            }
            '*' if self.is_zero() => Self::bounded(self.fraction, self.exponent + rhs.exponent),
            '*' if rhs.is_zero() => Self::bounded(Fixed::ZERO, self.exponent + rhs.exponent),
            '*' => Self::normalize(
                self.fraction.mul(rhs.fraction),
                self.exponent + rhs.exponent,
            ),
            // Native division checks the shifted dividend first. A zero
            // dividend returns zero even for a zero LongDouble divisor.
            '/' if native && self.fraction == Fixed::ZERO => Some(Self::ZERO),
            '/' if rhs.is_zero() => None,
            '/' => Self::normalize(
                Self::quotient(self.fraction, rhs.fraction, native)?,
                self.exponent - rhs.exponent + i32::from(native),
            ),
            _ => None,
        }
    }

    pub(crate) fn cmp(self, other: Self) -> std::cmp::Ordering {
        let sign = |x: Self| if x.is_zero() { 0i8 } else if x.fraction.negative { -1 } else { 1 };
        let s = sign(self);
        let order = s.cmp(&sign(other));
        if !order.is_eq() || s == 0 {
            return order;
        }
        let abs = self.exponent.cmp(&other.exponent)
            .then_with(|| self.fraction.magnitude_cmp(other.fraction));
        if s < 0 { abs.reverse() } else { abs }
    }

    // The KS formatted conversion first rounds a signed mantissa in a
    // bounded buffer, then moves its decimal point and rounds again. The
    // capacity includes the terminator. A short buffer produces "ERROR".
    pub(crate) fn formatted(
        self, places: usize, plus: bool, capacity: usize, point: bool,
    ) -> String {
        let n = capacity.min(256);
        let digits = places.min(57);
        if n < digits + 3 + usize::from(plus) {
            return "ERROR".into();
        }
        if self.is_zero() {
            let mut out = if plus { "+0" } else { "0" }.to_owned();
            if digits != 0 || point {
                out.push('.');
                out.push_str(&"0".repeat(digits));
            }
            return out;
        }
        if n < 5 {
            return "ERROR".into();
        }
        let (value, exp) = display_parts(self.fraction, self.exponent);
        let mut buf = [0u8; 258];
        buf[0] = if value.negative { b'-' } else { b'+' };
        buf[1] = b'0';
        buf[2] = b'.';
        let last = n.min(57) - 2;
        let mut fraction = Fixed::positive(value.limbs);
        for b in &mut buf[3..=last] {
            fraction = fraction.times(10);
            *b = b'0' + fraction.limbs[3] as u8;
            fraction.limbs[3] = 0;
        }
        if buf[last] >= b'5' && !carry_digit(&mut buf[3..last]) {
            buf[1] = b'1';
        }
        buf[last] = 0;
        // The two optional characters occupy real positions in the
        // intermediate buffer even when omitted from the final result.
        let shift_left = |b: &mut [u8], start: usize| {
            b[n - 2] = b'0';
            b.copy_within(start + 1..n - 1, start);
        };
        let mut dot = 2;
        if !plus && !value.negative {
            shift_left(&mut buf, 0);
            dot -= 1;
        }
        if exp >= 0 {
            if exp > 0 && buf[dot - 1] == b'0' {
                shift_left(&mut buf, dot - 1);
                dot -= 1;
            }
            let end = dot + exp as usize;
            if end + 1 + digits >= n {
                return "ERROR".into();
            }
            while dot < end {
                buf.swap(dot, dot + 1);
                dot += 1;
            }
        } else {
            let count = (exp.unsigned_abs() as usize).min(digits + 1);
            buf.copy_within(dot + 1..dot + 2 + digits - count, dot + 1 + count);
            buf[dot + 1..dot + 1 + count].fill(b'0');
        }

        let mut end = dot + digits + usize::from(digits != 0 || point);
        if buf[dot + digits + 1] >= b'5' {
            let start = usize::from(matches!(buf[0], b'+' | b'-'));
            if !carry_digit(&mut buf[dot + 1..dot + 1 + digits])
                && !carry_digit(&mut buf[start..dot])
            {
                if dot + digits + 2 >= n {
                    return "ERROR".into();
                }
                buf[start] = b'1';
                buf[dot] = b'0';
                buf[dot + 1] = b'.';
                if digits != 0 {
                    buf[dot + digits + 1] = b'0';
                }
                end = dot + digits + 2;
            }
        }
        let first_nul = buf[..end].iter().position(|&b| b == 0).unwrap_or(end);
        String::from_utf8_lossy(&buf[..first_nul]).into_owned()
    }

    pub(crate) fn ks_text(self) -> String {
        if self.is_zero() {
            return "0".into();
        }
        let (m, e) = display_parts(self.fraction, self.exponent);
        let places = 50 - e.unsigned_abs().to_string().len();
        let mut fraction = Fixed::positive(m.limbs);
        let sign = if m.negative { "-" } else { "+" };
        let mut digits = [0u8; 50];
        for d in &mut digits[..=places] {
            fraction = fraction.times(10);
            *d = fraction.limbs[3] as u8;
            fraction.limbs[3] = 0;
        }
        if digits[places] >= 5 {
            let mut i = places;
            while i > 0 && digits[i - 1] == 9 {
                i -= 1;
                digits[i] = 0;
            }
            if i == 0 {
                return format!("{sign}1.e{e:+}");
            }
            digits[i - 1] += 1;
        }
        let n = digits[..places]
            .iter()
            .rposition(|&d| d != 0)
            .map_or(0, |i| i + 1);
        let tail: String = digits[..n].iter().map(|&d| (b'0' + d) as char).collect();
        format!("{sign}0.{tail}e{e:+}")
    }
}
