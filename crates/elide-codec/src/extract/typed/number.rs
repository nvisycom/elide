//! A number, and the forms a typed field can hold it in.

use std::fmt;

/// The numbers a typed field can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NumberForm {
    /// A whole number from `min` to `max`, both included, as an integer type
    /// holds: `vt:i4` holds `i32`'s.
    Integer {
        /// The least it holds, itself included.
        min: i64,
        /// The most it holds, itself included.
        max: i64,
    },
    /// A number with a fraction and an exponent if it has them, as `f32`
    /// holds: `1e39` is none.
    Float32,
    /// A number with a fraction and an exponent if it has them, as `f64`
    /// holds.
    Float64,
    /// A number with a fraction if it has one, and no exponent, as
    /// `xsd:decimal` writes it: `1000`, not `1e3`.
    Decimal,
}

impl NumberForm {
    /// The integers an integer type of `bits` bits holds, signed or not; an
    /// unsigned type of 63 bits or more holds those an `i64` does.
    ///
    /// # Panics
    ///
    /// If `bits` is 0.
    #[must_use]
    pub const fn integer(bits: u32, signed: bool) -> Self {
        assert!(bits > 0, "an integer type has at least one bit");
        let (min, max) = match (signed, bits) {
            (true, 64..) => (i64::MIN, i64::MAX),
            (false, 63..) => (0, i64::MAX),
            (true, _) => (-(1 << (bits - 1)), (1 << (bits - 1)) - 1),
            (false, _) => (0, (1 << bits) - 1),
        };
        Self::Integer { min, max }
    }

    /// `text` as a number of this form, or `None` when it is none.
    ///
    /// An integer is digits with a sign if it has one; a decimal adds a
    /// fraction, and a float an exponent too. Nothing else is read: no spaces,
    /// no thousands separators, no `NaN` or infinity.
    #[must_use]
    pub fn read(self, text: &str) -> Option<Number> {
        match self {
            Self::Integer { min, max } => {
                if !is_integer(text.as_bytes()) {
                    return None;
                }
                let value: i64 = text.parse().ok()?;
                (min..=max)
                    .contains(&value)
                    .then(|| Number(value.to_string()))
            }
            Self::Float32 => {
                let finite = text.parse::<f32>().is_ok_and(f32::is_finite);
                (is_float(text.as_bytes()) && finite).then(|| Number(text.to_owned()))
            }
            Self::Float64 => {
                let finite = text.parse::<f64>().is_ok_and(f64::is_finite);
                (is_float(text.as_bytes()) && finite).then(|| Number(text.to_owned()))
            }
            Self::Decimal => is_decimal(text.as_bytes()).then(|| Number(text.to_owned())),
        }
    }
}

/// A number a typed field holds, written as it is read: an integer without a
/// `+` or leading zeros, a float or a decimal as it was given.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Number(String);

impl Number {
    /// The number as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether `text` is an integer: digits, with a sign if it has one.
fn is_integer(text: &[u8]) -> bool {
    let digits = text.strip_prefix(b"-").or_else(|| text.strip_prefix(b"+"));
    let digits = digits.unwrap_or(text);
    !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
}

/// Whether `text` is a float: a decimal, then an exponent if it has one.
fn is_float(text: &[u8]) -> bool {
    match text.iter().position(|&b| b == b'e' || b == b'E') {
        Some(at) => is_decimal(&text[..at]) && is_integer(&text[at + 1..]),
        None => is_decimal(text),
    }
}

/// Whether `text` is a decimal: an integer, then a fraction if it has one.
fn is_decimal(text: &[u8]) -> bool {
    let (whole, fraction) = match text.iter().position(|&b| b == b'.') {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    is_integer(whole)
        && fraction.is_none_or(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_integer_is_read_within_its_type() {
        let i32s = NumberForm::integer(32, true);
        assert_eq!(i32s.read("-42").unwrap().as_str(), "-42");
        assert_eq!(i32s.read("+007").unwrap().as_str(), "7");
        assert_eq!(i32s.read("2147483647").unwrap().as_str(), "2147483647");
        for text in ["2147483648", "4.2", "1e3", " 42", "", "-", "0x10"] {
            assert_eq!(i32s.read(text), None, "{text}");
        }
        let u8s = NumberForm::integer(8, false);
        assert!(u8s.read("255").is_some());
        assert_eq!(u8s.read("256"), None);
        assert_eq!(u8s.read("-1"), None);
        let u64s = NumberForm::integer(64, false);
        assert_eq!(u64s.read("-1"), None);
        assert_eq!(NumberForm::integer(63, false), u64s);
    }

    #[test]
    fn a_float_is_read_as_given_within_its_type() {
        for text in ["94", "-1.5", "2.5E+3", "1e-7", "0.0"] {
            assert_eq!(NumberForm::Float64.read(text).unwrap().as_str(), text);
            assert_eq!(NumberForm::Float32.read(text).unwrap().as_str(), text);
        }
        for text in [
            "", "1.", ".5", "1e", "1.5e2.5", "NaN", "inf", "1e999", "1,000", " 1",
        ] {
            assert_eq!(NumberForm::Float64.read(text), None, "{text}");
        }
        assert!(NumberForm::Float64.read("1e39").is_some());
        assert_eq!(NumberForm::Float32.read("1e39"), None);
    }

    #[test]
    fn a_decimal_is_read_as_given_without_an_exponent() {
        for text in ["94", "-1.5", "0.0", "123456789012345678901234567890.5"] {
            assert_eq!(NumberForm::Decimal.read(text).unwrap().as_str(), text);
        }
        for text in ["", "1.", ".5", "1e3", "2.5E+3", "NaN", "1,000", " 1"] {
            assert_eq!(NumberForm::Decimal.read(text), None, "{text}");
        }
    }
}
