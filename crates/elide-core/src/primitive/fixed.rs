//! Fixed-point storage for the fractional values an audit hash covers.
//!
//! A value stored as whole millionths reads back exactly from any decimal
//! form of it: the parsed number lands within a rounding error of the
//! original, far inside the half step that would move it to a neighbour. A
//! hash over the step count therefore verifies after a trip through JSON
//! with any parser, which a hash over float bits does not.
//!
//! The scale is part of the audit hash format: changing it changes the hash
//! of every value stored this way.

/// Steps per unit: values are stored as whole millionths.
pub(crate) const MICROS: f64 = 1_000_000.0;

/// `value` in whole millionths, rounded to the nearest step.
///
/// Saturates at the `i64` bounds; NaN gives `0`.
pub(crate) const fn to_micros(value: f64) -> i64 {
    (value * MICROS).round() as i64
}

/// The value `micros` whole millionths stand for.
pub(crate) const fn from_micros(micros: i64) -> f64 {
    micros as f64 / MICROS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_off_by_an_ulp_reads_back_to_the_same_step() {
        for micros in [0, 1, 350_000, 849_999, 999_999, 1_000_000, -123_456] {
            let value = from_micros(micros);
            for nearby in [value.next_down(), value, value.next_up()] {
                assert_eq!(to_micros(nearby), micros, "{nearby}");
            }
        }
    }

    #[test]
    fn non_finite_values_saturate() {
        assert_eq!(to_micros(f64::NAN), 0);
        assert_eq!(to_micros(f64::INFINITY), i64::MAX);
        assert_eq!(to_micros(f64::NEG_INFINITY), i64::MIN);
    }
}
