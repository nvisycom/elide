//! [`FixedScale`]: fixed-point steps for the fractional values an audit hash
//! covers.

/// A fixed-point scale: how many whole steps one unit is divided into.
///
/// A fractional value an audit hash covers, such as a confidence or a box
/// edge, is stored as a whole number of steps rather than a float. A step
/// written as a decimal reads back within a rounding error of itself, so a hash
/// over step counts verifies after a trip through any serialized form, which a
/// hash over float bits does not.
///
/// A value becomes steps one of three ways: to the [nearest] step, for a score
/// or a factor, or [down] and [up], for the edges of a region, so the stored
/// region still covers every point of the original. Rounding down and up count
/// a value within a few units in the last place of a step as that step, so a
/// step read back one unit off lands on itself rather than on a neighbour; the
/// region gives up at most that much coverage, far below any pixel.
///
/// A type's scale is part of the audit hash format: changing it changes the
/// hash of every value stored at it.
///
/// [nearest]: Self::nearest
/// [down]: Self::floor
/// [up]: Self::ceil
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FixedScale(f64);

impl FixedScale {
    /// Millionths: a million steps per unit.
    pub const MICROS: Self = Self(1_000_000.0);

    /// A scale of `steps_per_unit` steps to one unit.
    ///
    /// # Panics
    ///
    /// When `steps_per_unit` is not finite and positive; in a `const`, when
    /// the program compiles.
    #[must_use]
    pub const fn new(steps_per_unit: f64) -> Self {
        assert!(
            steps_per_unit.is_finite() && steps_per_unit > 0.0,
            "a scale has a finite, positive number of steps per unit"
        );
        Self(steps_per_unit)
    }

    /// How many steps one unit is divided into.
    #[must_use]
    pub const fn steps_per_unit(self) -> f64 {
        self.0
    }

    /// `value` in whole steps, rounded to the nearest one.
    ///
    /// Saturates at the `i64` bounds; NaN gives `0`.
    #[must_use]
    pub const fn nearest(self, value: f64) -> i64 {
        (value * self.0).round() as i64
    }

    /// `value` in whole steps, rounded down: the step at or below it.
    ///
    /// A value within a few units in the last place of a step counts as that
    /// step. Saturates at the `i64` bounds; NaN gives `0`.
    #[must_use]
    pub const fn floor(self, value: f64) -> i64 {
        let steps = value * self.0;
        match self.on_step(steps) {
            Some(step) => step,
            None => steps.floor() as i64,
        }
    }

    /// `value` in whole steps, rounded up: the step at or above it.
    ///
    /// A value within a few units in the last place of a step counts as that
    /// step. Saturates at the `i64` bounds; NaN gives `0`.
    #[must_use]
    pub const fn ceil(self, value: f64) -> i64 {
        let steps = value * self.0;
        match self.on_step(steps) {
            Some(step) => step,
            None => steps.ceil() as i64,
        }
    }

    /// The value `steps` whole steps stand for.
    #[must_use]
    pub const fn value(self, steps: i64) -> f64 {
        steps as f64 / self.0
    }

    /// The step `steps` lies on, when it is within a few units in the last
    /// place of one: of the value, or of one unit when the value is smaller.
    ///
    /// The floor of a unit covers a value computed from larger ones, such as
    /// a box's far edge summed from its origin and size, whose error is on the
    /// scale of the operands rather than of the result.
    const fn on_step(self, steps: f64) -> Option<i64> {
        let nearest = steps.round();
        let magnitude = if steps.abs() > self.0 {
            steps.abs()
        } else {
            self.0
        };
        if (steps - nearest).abs() <= magnitude * 16.0 * f64::EPSILON {
            Some(nearest as i64)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MICROS: FixedScale = FixedScale::MICROS;

    #[test]
    fn a_value_off_by_an_ulp_reads_back_to_the_same_step() {
        for steps in [0, 1, 350_000, 849_999, 999_999, 1_000_000, -123_456] {
            let value = MICROS.value(steps);
            for nearby in [value.next_down(), value, value.next_up()] {
                assert_eq!(MICROS.nearest(nearby), steps, "{nearby}");
                assert_eq!(MICROS.floor(nearby), steps, "{nearby}");
                assert_eq!(MICROS.ceil(nearby), steps, "{nearby}");
            }
        }
    }

    #[test]
    fn a_value_between_steps_rounds_down_and_up() {
        assert_eq!(MICROS.floor(0.100_000_4), 100_000);
        assert_eq!(MICROS.ceil(0.100_000_4), 100_001);
        assert_eq!(MICROS.floor(-0.100_000_4), -100_001);
        assert_eq!(MICROS.ceil(-0.100_000_4), -100_000);
        assert_eq!(MICROS.nearest(0.100_000_4), 100_000);
    }

    /// A far edge summed from an origin and a size that cancel lands on the
    /// step between them, though the sum is a few units in the last place off.
    #[test]
    fn a_sum_of_steps_lands_on_its_step() {
        let sum = -0.3 + 0.3_f64.next_up();
        assert_ne!(sum, 0.0);
        assert_eq!(MICROS.floor(sum), 0);
        assert_eq!(MICROS.ceil(sum), 0);
    }

    #[test]
    fn non_finite_values_saturate() {
        for round in [FixedScale::nearest, FixedScale::floor, FixedScale::ceil] {
            assert_eq!(round(MICROS, f64::NAN), 0);
            assert_eq!(round(MICROS, f64::INFINITY), i64::MAX);
            assert_eq!(round(MICROS, f64::NEG_INFINITY), i64::MIN);
        }
    }
}
