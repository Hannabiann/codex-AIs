//! String coercion of a native numeric Field, distinct from its precise Value.
//!
//! The native formatter uses a 12-byte buffer, including the terminator. A
//! one-digit exponent leaves four significant digits. Decimal normalization
//! uses a 192-bit binary exponential; decimal rounding alone disagrees at ties.
//! SQL projections reuse this fraction type and its normalization constants.
//! Field values and report totals keep their existing storage. Factors depend on the binary
//! exponent and are initialized once, rather than recalculated for every field.
use std::cmp::Ordering;
use std::sync::OnceLock;

#[path = "sql_long_double.rs"]
pub(crate) mod binary;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fixed {
    // Unsigned magnitude, little-endian limbs, with 192 fractional bits.
    limbs: [u64; 4],
    negative: bool,
}

impl Fixed {
    const ZERO: Self = Self::positive([0; 4]);
    const ONE: Self = Self::positive([0, 0, 0, 1]);
    const UNIT: Self = Self::positive([1, 0, 0, 0]);

    const fn positive(limbs: [u64; 4]) -> Self { Self { limbs, negative: false } }
    fn signed(limbs: [u64; 4], negative: bool) -> Self {
        Self { limbs, negative: negative && limbs != [0; 4] }
    }
    fn neg(self) -> Self { Self::signed(self.limbs, !self.negative) }
    fn magnitude_cmp(self, rhs: Self) -> Ordering {
        self.limbs.iter().rev().cmp(rhs.limbs.iter().rev())
    }
    fn cmp(self, rhs: Self) -> Ordering {
        match (self.negative, rhs.negative) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (true, true) => rhs.magnitude_cmp(self),
            _ => self.magnitude_cmp(rhs),
        }
    }
    fn add(self, rhs: Self) -> Self {
        let mut out = [0; 4];
        if self.negative == rhs.negative {
            let mut carry = 0u128;
            for (i, v) in out.iter_mut().enumerate() {
                let n = self.limbs[i] as u128 + rhs.limbs[i] as u128 + carry;
                *v = n as u64;
                carry = n >> 64;
            }
            debug_assert_eq!(carry, 0);
            Self::signed(out, self.negative)
        } else {
            let (a, b) = if self.magnitude_cmp(rhs).is_lt() { (rhs, self) } else { (self, rhs) };
            let mut borrow = false;
            for (i, v) in out.iter_mut().enumerate() {
                let (n, b1) = a.limbs[i].overflowing_sub(b.limbs[i]);
                let (n, b2) = n.overflowing_sub(u64::from(borrow));
                *v = n;
                borrow = b1 || b2;
            }
            Self::signed(out, a.negative)
        }
    }
    fn shl(self, bits: u32) -> Self {
        let mut out = [0; 4];
        let words = (bits / 64) as usize;
        let bits = bits % 64;
        for (i, &v) in self.limbs.iter().enumerate() {
            if let Some(d) = out.get_mut(i + words) { *d |= v << bits; }
            if bits != 0 {
                if let Some(d) = out.get_mut(i + words + 1) { *d |= v >> (64 - bits); }
            }
        }
        Self::signed(out, self.negative)
    }
    fn shr(self, bits: u32) -> Self {
        debug_assert!(bits < 64);
        if bits == 0 { return self; }
        let mut out = [0; 4];
        for (i, v) in out.iter_mut().enumerate() {
            *v = self.limbs[i] >> bits;
            if i + 1 < 4 { *v |= self.limbs[i + 1] << (64 - bits); }
        }
        let v = Self::signed(out, self.negative);
        // Native arithmetic right shift rounds a negative fraction down.
        if self.negative && self.limbs[0] << (64 - bits) != 0 { v.add(Self::UNIT.neg()) } else { v }
    }
    fn mul(self, rhs: Self) -> Self {
        self.mul_at::<0>(rhs)
    }
    // A SQL literal has six more bytes of precision until its final
    // normalization. The multiplication and tie rule are otherwise identical.
    fn mul_at<const EXTRA: u32>(self, rhs: Self) -> Self {
        let mut product = [0u64; 8];
        for i in 0..4 {
            let mut carry = 0u128;
            for j in 0..4 {
                let n = self.limbs[i] as u128 * rhs.limbs[j] as u128
                    + product[i + j] as u128 + carry;
                product[i + j] = n as u64;
                carry = n >> 64;
            }
            product[i + 4] = carry as u64;
        }
        let (mut v, round) = if EXTRA == 0 {
            debug_assert_eq!(product[7], 0);
            (Self::positive(product[3..7].try_into().unwrap()), product[2] >> 63)
        } else {
            debug_assert!(EXTRA < 64 && product[7] >> EXTRA == 0);
            let limbs = std::array::from_fn(|i| {
                (product[i + 3] >> EXTRA) | (product[i + 4] << (64 - EXTRA))
            });
            (Self::positive(limbs), (product[3] >> (EXTRA - 1)) & 1)
        };
        if round != 0 { v = v.add(Self::UNIT); }
        Self::signed(v.limbs, self.negative != rhs.negative)
    }
    fn times(self, n: i32) -> Self {
        let mut out = [0; 4];
        let mut carry = 0u128;
        for (i, v) in out.iter_mut().enumerate() {
            let p = self.limbs[i] as u128 * n.unsigned_abs() as u128 + carry;
            *v = p as u64;
            carry = p >> 64;
        }
        debug_assert_eq!(carry, 0);
        Self::signed(out, self.negative != (n < 0))
    }
    fn reciprocal<const EXTRA: u32>(n: u32) -> Self {
        let mut out = [0; 4];
        let one = Self::ONE.shl(EXTRA);
        let mut remainder = 0u128;
        for i in (0..4).rev() {
            let v = (remainder << 64) | one.limbs[i] as u128;
            out[i] = (v / n as u128) as u64;
            remainder = v % n as u128;
        }
        let v = Self::positive(out);
        if remainder * 2 >= n as u128 { v.add(Self::UNIT) } else { v }
    }
    fn ceil(self) -> i32 {
        let whole = self.limbs[3] as i32;
        if self.negative { -whole } else { whole + i32::from(self.limbs[..3] != [0; 3]) }
    }
    fn exp<const EXTRA: u32>(self) -> Self {
        let mut sum = Self::ONE.shl(EXTRA).add(self);
        let mut term = self;
        let mut n = 2;
        while term != Self::ZERO {
            term = term.mul_at::<EXTRA>(self).mul_at::<EXTRA>(Self::reciprocal::<EXTRA>(n));
            sum = sum.add(term);
            n += 1;
        }
        sum
    }
}

#[derive(Clone, Copy)]
struct Normalization { shift: u32, exponent: i32, multiplier: Fixed }

fn normalization(binary_exponent: i32) -> Normalization {
    static CACHE: [OnceLock<Normalization>; 1025] = [const { OnceLock::new() }; 1025];
    let compute = || {
        // Rounded mathematical constants: ln(2)/4, ln(10)/4 and log10(2).
        let ln2 = Fixed::positive([0xd03cd0c99ca62d8b, 0xf278ece600fcbdab, 0x2c5c85fdf473de6a, 0]).neg();
        let ln10 = Fixed::positive([0xe28fecf9da5df90f, 0xea56d62b82d30a28, 0x935d8dddaaa8ac16, 0]).neg();
        let log10_2 = Fixed::positive([0x13569862a1e8f9a5, 0x47c4acd605be48bc, 0x4d104d427de7fbcc, 0]);
        let exponent = log10_2.times(binary_exponent).ceil();
        // The native integer conversion loses the sign when a negative
        // product truncates to zero, so its subsequent increment yields one.
        let exponent = if exponent == 0 { 1 } else { exponent };
        let mut binary = binary_exponent;
        while log10_2.times(binary + 1).cmp(Fixed::ONE.times(exponent)).is_lt() { binary += 1; }
        let shift = (binary - binary_exponent) as u32;
        let leading = 192 - (32 - binary.unsigned_abs().leading_zeros());
        let k = Fixed::UNIT.times(binary).shl(leading);
        let e = Fixed::UNIT.times(exponent).shl(leading);
        let power = e.mul(ln10).add(k.mul(ln2).neg()).shl(194 - leading);
        Normalization { shift, exponent, multiplier: power.exp::<0>() }
    };
    // Large SQL exponents are uncommon. Do not size a cache from input.
    match CACHE.get((i64::from(binary_exponent) + 512) as usize) {
        Some(entry) => *entry.get_or_init(compute),
        None => compute(),
    }
}

fn unpack(bytes: &[u8; 34], limit: i32) -> Result<(Fixed, i32), String> {
    let m: [u8; 25] = std::array::from_fn(|i| bytes[if i == 24 { i } else { i ^ 1 }]);
    let e: [u8; 7] = std::array::from_fn(|i| bytes[26 + if i == 6 { i } else { i ^ 1 }]);
    if !matches!(m[0], 0 | 255) || !matches!(e[0], 0 | 255) { return Err("invalid native LongDouble sign".into()); }
    let mut exponent = if e[0] == 255 { -1i64 } else { 0 };
    for b in &e[1..] { exponent = (exponent << 8) | *b as i64; }
    if exponent.unsigned_abs() > limit as u64 { return Err("native LongDouble exponent exceeds supported precision".into()); }
    let mut limbs = [0; 4];
    for (i, b) in m[1..].rchunks_exact(8).enumerate() { limbs[i] = u64::from_be_bytes(b.try_into().unwrap()); }
    let negative = m[0] == 255;
    if negative {
        let mut carry = true;
        for v in &mut limbs[..3] {
            (*v, carry) = (!*v).overflowing_add(u64::from(carry));
        }
        limbs[3] = u64::from(carry);
    }
    Ok((Fixed::signed(limbs, negative), exponent as i32))
}

fn display_parts(mut value: Fixed, exponent: i32) -> (Fixed, i32) {
    let mut decimal_exponent = 0;
    if exponent != 0 {
        let n = normalization(exponent);
        value = value.shr(n.shift).mul(n.multiplier);
        decimal_exponent = n.exponent;
        // Native normalization's 0.1 comparator ends at a byte boundary.
        let threshold = Fixed::positive([0x9999999999999900, 0x9999999999999999, 0x1999999999999999, 0]);
        if value.magnitude_cmp(threshold).is_lt() { value = value.times(10); decimal_exponent -= 1; }
    }
    (value, decimal_exponent)
}

pub(super) fn text(bytes: &[u8; 34]) -> Result<String, String> {
    let (value, exponent) = unpack(bytes, 512)?;
    if value == Fixed::ZERO { return Ok("0".into()); }
    let negative = value.negative;
    let (value, decimal_exponent) = display_parts(value, exponent);
    let precision = 5 - decimal_exponent.unsigned_abs().to_string().len() as u32;
    let digits = (value.times(10i32.pow(precision + 1)).limbs[3] + 5) / 10;
    let mantissa = if digits == 10u64.pow(precision) { "1.".to_owned() } else {
        format!("0.{}", format!("{digits:0>width$}", width = precision as usize).trim_end_matches('0'))
    };
    Ok(format!("{}{mantissa}e{decimal_exponent:+}", if negative { "-" } else { "+" }))
}
