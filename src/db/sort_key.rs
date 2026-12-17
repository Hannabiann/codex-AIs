//! Common DB40 collation for SQL ORDER BY and KS document lists.
use super::fields::Value;
use std::cmp::Ordering;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Number(u32),
    Numeric(u64),
    ListNumeric(Vec<u8>),
    Text(Vec<u8>),
    Date(i16, u8, u8),
    // In an explicit mixed-area List the same attribute number
    // can refer to a calendar field in one area and a link in another.
    Link(u32),
    Stamp([u8; 8]),
    Decimal(Vec<u8>),
    Missing,
}

impl Key {
    pub(crate) fn field(value: Option<&Value>, number_string: bool, list: bool) -> Self {
        match value {
            Some(Value::Integer(n)) => Self::Number(*n),
            Some(Value::String(bytes)) => {
                if number_string {
                    let text = super::decode(bytes);
                    if list {
                        return Self::ListNumeric(crate::ks::sql::list_number_key(&text));
                    }
                    if let Some(key) = crate::ks::sql::numeric_sort_key(&text) {
                        return Self::Numeric(key);
                    }
                }
                Self::Text(super::text_sort_key(bytes))
            }
            Some(Value::Date(v)) => Self::Date(i16::from_le_bytes([v[0], v[1]]), v[2], v[3]),
            Some(Value::Timestamp(v)) => Self::Stamp(*v),
            Some(Value::Decimal(v)) => Self::Decimal(super::writer::decimal_key(v)),
            _ => Self::Missing,
        }
    }

    /// An absent attribute stays after real values in either direction.
    pub(crate) fn compare(&self, rhs: &Self, descending: bool) -> Ordering {
        match (self, rhs) {
            (Self::Missing, Self::Missing) => return Ordering::Equal,
            (Self::Missing, _) => return Ordering::Greater,
            (_, Self::Missing) => return Ordering::Less,
            _ => (),
        }
        let order = match (self, rhs) {
            (Self::Decimal(a), Self::Decimal(b)) => super::writer::decimal_cmp(a, b),
            _ => self.cmp(rhs),
        };
        if descending {
            order.reverse()
        } else {
            order
        }
    }
}
