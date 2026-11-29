//! KS scalar numbers retain their integer/real tag through expressions.
//! The 5.3 VM stores signed 64-bit integers (bytecode 0x03 / 0x56) and
//! binary64 reals (0x3f). LongDouble is a separate database decimal object.
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug)]
pub enum Number {
    Integer(i64),
    Real(f64),
}
impl Number {
    /// For integer-valued host APIs whose old interface transports an f64.
    /// Source literals, arithmetic and parseFloat must NOT use this inference.
    pub fn host(n: f64) -> Self {
        if n.is_finite() && n.fract() == 0.0 && n >= i64::MIN as f64 && n < 9223372036854775808.0 {
            Self::Integer(n as i64)
        } else {
            Self::Real(n)
        }
    }
    pub fn literal(s: &str) -> Result<Self, &'static str> {
        if s.starts_with("0x") || s.starts_with("0X") {
            return u64::from_str_radix(&s[2..], 16)
                .map(|n| Self::Integer(n as i64))
                .map_err(|_| "bad hexadecimal integer");
        }
        if s.contains(['.', 'e', 'E']) {
            return s.parse().map(Self::Real).map_err(|_| "bad real number");
        }
        let radix = if s.len() > 1 && s.starts_with('0') {
            8
        } else {
            10
        };
        u64::from_str_radix(s, radix)
            .map(|n| Self::Integer(n as i64))
            .map_err(|_| "bad integer")
    }
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Integer(n) => n as f64,
            Self::Real(n) => n,
        }
    }
    pub fn integer(self) -> Option<i64> {
        if let Self::Integer(n) = self {
            Some(n)
        } else {
            None
        }
    }
    pub fn is_finite(self) -> bool {
        self.as_f64().is_finite()
    }
    pub fn is_nan(self) -> bool {
        self.as_f64().is_nan()
    }
    pub fn fract(self) -> f64 {
        self.as_f64().fract()
    }
    pub fn strict_equal(self, other: Self) -> bool {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Real(a), Self::Real(b)) => a == b,
            _ => false,
        }
    }
    pub fn compare(self, other: Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => Some(a.cmp(&b)),
            (Self::Real(a), Self::Real(b)) => a.partial_cmp(&b),
            (Self::Integer(a), Self::Real(b)) => {
                if b.is_nan() {
                    return None;
                }
                if b >= 9223372036854775808.0 {
                    return Some(Ordering::Less);
                }
                if b < i64::MIN as f64 {
                    return Some(Ordering::Greater);
                }
                let c = a.cmp(&(b as i64));
                if c != Ordering::Equal {
                    Some(c)
                } else {
                    0.0f64.partial_cmp(&b.fract())
                }
            }
            (Self::Real(a), Self::Integer(b)) => Self::Integer(b)
                .compare(Self::Real(a))
                .map(Ordering::reverse),
        }
    }
    pub fn total_cmp(&self, other: &Self) -> Ordering {
        self.compare(*other)
            .unwrap_or_else(|| self.as_f64().total_cmp(&other.as_f64()))
    }
    pub fn neg(self) -> Self {
        match self {
            Self::Integer(n) => Self::Integer(n.wrapping_neg()),
            Self::Real(n) => Self::Real(-n),
        }
    }
    pub fn arithmetic(self, op: &str, other: Self) -> Result<Self, &'static str> {
        if matches!(op, "/" | "%") && other == 0.0 {
            return Err("Division by zero");
        }
        if let (Self::Integer(a), Self::Integer(b)) = (self, other) {
            return Ok(Self::Integer(match op {
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" => a.wrapping_div(b),
                "%" => a.wrapping_rem(b),
                "&" => a & b,
                "|" => a | b,
                "^" => a ^ b,
                "<<" => a.wrapping_shl(b as u32),
                ">>" => a.wrapping_shr(b as u32),
                // Native unsigned-right-shift intentionally uses a 32-bit payload.
                ">>>" => (a as u32).wrapping_shr(b as u32) as i64,
                _ => return Err("Invalid numeric operator"),
            }));
        }
        let (a, b) = (self.as_f64(), other.as_f64());
        Ok(Self::Real(match op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            "/" => a / b,
            _ => return Err("Integer operands required"),
        }))
    }
}
impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        self.compare(*other) == Some(Ordering::Equal)
    }
}
impl PartialEq<f64> for Number {
    fn eq(&self, other: &f64) -> bool {
        self.compare(Self::Real(*other)) == Some(Ordering::Equal)
    }
}
impl PartialEq<Number> for f64 {
    fn eq(&self, other: &Number) -> bool {
        other == self
    }
}
impl PartialOrd<f64> for Number {
    fn partial_cmp(&self, other: &f64) -> Option<Ordering> {
        self.compare(Self::Real(*other))
    }
}
impl std::fmt::Display for Number {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Integer(n) => n.fmt(f),
            Self::Real(n) => n.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Number::{self, Integer as I, Real as R};
    use std::cmp::Ordering;

    #[test]
    fn integer_precision_and_real_tags_survive_arithmetic() {
        assert!(I(9).arithmetic("/", I(2)).unwrap().strict_equal(I(4)));
        assert!(I(-9).arithmetic("/", I(2)).unwrap().strict_equal(I(-4)));
        assert!(I(9).arithmetic("/", I(-2)).unwrap().strict_equal(I(-4)));
        assert!(I(9).arithmetic("/", R(2.0)).unwrap().strict_equal(R(4.5)));
        assert!(R(8.0).arithmetic("/", I(2)).unwrap().strict_equal(R(4.0)));
        assert!(I(9007199254740993)
            .arithmetic("+", I(2))
            .unwrap()
            .strict_equal(I(9007199254740995)));
        assert!(I(i64::MAX)
            .arithmetic("+", I(1))
            .unwrap()
            .strict_equal(I(i64::MIN)));
        assert!(I(i64::MIN)
            .arithmetic("/", I(-1))
            .unwrap()
            .strict_equal(I(i64::MIN)));
        assert!(I(9).arithmetic("/", I(0)).is_err());
        assert!(R(9.0).arithmetic("/", R(-0.0)).is_err());
        assert!(R(9.0).arithmetic("%", I(2)).is_err());
    }

    #[test]
    fn mixed_comparisons_do_not_round_large_integers() {
        assert_eq!(
            I(9007199254740993).compare(R(9007199254740992.0)),
            Some(Ordering::Greater)
        );
        assert_eq!(
            I(i64::MAX).compare(R(9223372036854775808.0)),
            Some(Ordering::Less)
        );
        assert_eq!(
            I(i64::MIN).compare(R(-9223372036854775808.0)),
            Some(Ordering::Equal)
        );
        assert_eq!(I(-9).compare(R(-9.5)), Some(Ordering::Greater));
        assert_eq!(I(9).compare(R(f64::NAN)), None);
        assert_eq!(I(9), R(9.0));
        assert!(!I(9).strict_equal(R(9.0)));
    }

    #[test]
    fn literals_keep_the_written_type() {
        assert!(Number::literal("9").unwrap().strict_equal(I(9)));
        for token in ["9.0", "9.", "9e0"] {
            assert!(Number::literal(token).unwrap().strict_equal(R(9.0)));
        }
        assert!(Number::literal("010").unwrap().strict_equal(I(8)));
        assert!(Number::literal("9007199254740993")
            .unwrap()
            .strict_equal(I(9007199254740993)));
        assert!(Number::literal("09").is_err());
    }
}
