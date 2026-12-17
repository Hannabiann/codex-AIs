//! Arithmetic on projected JDBC values. Keep the 192-bit fraction between
//! operations and before getters. Conversion to a report Decimal here loses
//! the low bits of the field and changes subsequent cancellation and rounding.
use super::super::Decimal;
use super::{display_parts, unpack, Fixed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SqlNumber {
    fraction: Fixed,
    exponent: i32,
}

impl SqlNumber {
    const ZERO: Self = Self {
        fraction: Fixed::ZERO,
        exponent: 0,
    };

    pub(crate) fn from_decimal(d: Decimal) -> Result<Self, String> {
        Self::from_native(&d.to_native())
    }
    pub(crate) fn from_native(bytes: &[u8; 34]) -> Result<Self, String> {
        let (m, e) = unpack(bytes)?;
        Self::normalize(m, e)
            .ok_or_else(|| "native LongDouble exponent exceeds supported precision".into())
    }

    fn normalize(mut m: Fixed, mut e: i32) -> Option<Self> {
        if m == Fixed::ZERO {
            return Some(Self::ZERO);
        }
        // The only possible extra integer bit is a carry from rounding.
        let top = m.limbs.iter().rposition(|&v| v != 0)?;
        let bits = 64 * top as i32 + 64 - m.limbs[top].leading_zeros() as i32;
        if bits > 192 {
            m = m.shr((bits - 192) as u32);
        } else if bits < 192 {
            m = m.shl((192 - bits) as u32);
        }
        e += bits - 192;
        (-512..=512).contains(&e).then_some(Self {
            fraction: m,
            exponent: e,
        })
    }

    pub(crate) fn to_native(self) -> [u8; 34] {
        let mut bytes = [0; 25];
        for (dest, limb) in bytes[1..].rchunks_exact_mut(8).zip(self.fraction.limbs) {
            dest.copy_from_slice(&limb.to_be_bytes());
        }
        Decimal::pack_native(bytes, self.exponent as i64, self.fraction.negative)
    }

    fn align(self, exponent: i32) -> Fixed {
        let mut n = (exponent - self.exponent) as u32;
        let mut m = self.fraction;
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

    fn quotient(a: Fixed, b: Fixed) -> Option<Fixed> {
        if b == Fixed::ZERO {
            return None;
        }
        let negative = a.negative != b.negative;
        let divisor = Fixed::positive(b.limbs);
        let mut remainder = Fixed::positive(a.shr(1).limbs);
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

    pub(crate) fn arithmetic(self, op: char, mut rhs: Self) -> Option<Self> {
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
                let e = self.exponent.max(rhs.exponent) + 1;
                Self::normalize(self.align(e).add(rhs.align(e)), e)
            }
            '*' => Self::normalize(
                self.fraction.mul(rhs.fraction),
                self.exponent + rhs.exponent,
            ),
            '/' => Self::normalize(
                Self::quotient(self.fraction, rhs.fraction)?,
                self.exponent - rhs.exponent + 1,
            ),
            _ => None,
        }
    }

    pub(crate) fn ks_text(self) -> String {
        if self.fraction == Fixed::ZERO {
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
