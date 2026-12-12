//! Minimum-confidence cutoff in the closed range `0.0..=1.0`.

use std::fmt;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::{Confidence, is_unit_interval};
use crate::primitive::FixedScale;

/// A minimum-confidence cutoff in the closed range `0.0..=1.0`.
///
/// A [`Confidence`] at or above the threshold *passes*; below it is filtered
/// out. Kept a separate type from [`Confidence`] so a cutoff can never be
/// passed where a score is expected, or vice versa. Stored in the same whole
/// millionths as a score, so [`passes`] compares exactly.
///
/// [`Confidence`]: crate::primitive::Confidence
/// [`passes`]: Self::passes
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "f32", into = "f32"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(with = "f32"))]
pub struct ConfidenceThreshold(u32);

impl ConfidenceThreshold {
    /// Sensible default cutoff, `0.35`.
    ///
    /// Mirrors Presidio's default acceptance level: low enough to retain
    /// weak-but-plausible detections for a later layer to confirm, high enough
    /// to drop near-noise.
    pub const BASELINE: Self = Self(350_000);
    /// Maximum threshold, `1.0`; accepts only full confidence.
    pub const MAX: Self = Self(1_000_000);
    /// Minimum threshold, `0.0`; accepts everything.
    pub const MIN: Self = Self(0);

    /// Construct a threshold, returning [`None`] if the value is outside
    /// `0.0..=1.0` or not finite.
    pub const fn new(threshold: f32) -> Option<Self> {
        if is_unit_interval(threshold) {
            Some(Self(FixedScale::MICROS.nearest(threshold as f64) as u32))
        } else {
            None
        }
    }

    /// Construct a threshold, clamping out-of-range values into `[0, 1]`.
    ///
    /// NaN clamps to [`ConfidenceThreshold::MIN`]; an infinity clamps to the
    /// bound on its side. Mirrors [`Confidence::clamped`], for the common case
    /// of a literal cutoff known to be in range.
    ///
    /// [`Confidence::clamped`]: crate::primitive::Confidence::clamped
    pub fn clamped(threshold: f32) -> Self {
        if threshold.is_nan() {
            Self::MIN
        } else {
            Self(FixedScale::MICROS.nearest(f64::from(threshold.clamp(0.0, 1.0))) as u32)
        }
    }

    /// Whether `confidence` meets or exceeds this threshold.
    pub fn passes(self, confidence: Confidence) -> bool {
        confidence.micros() >= self.0
    }

    /// Threshold as a bare `f32`.
    pub const fn get(self) -> f32 {
        self.0 as f32 / FixedScale::MICROS.steps_per_unit() as f32
    }
}

#[cfg(feature = "serde")]
impl TryFrom<f32> for ConfidenceThreshold {
    type Error = &'static str;

    fn try_from(threshold: f32) -> Result<Self, Self::Error> {
        Self::new(threshold).ok_or("confidence threshold out of range 0.0..=1.0")
    }
}

impl From<ConfidenceThreshold> for f32 {
    fn from(threshold: ConfidenceThreshold) -> Self {
        threshold.get()
    }
}

impl fmt::Display for ConfidenceThreshold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.3}", self.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamped_clamps_out_of_range_and_nan() {
        assert_eq!(ConfidenceThreshold::clamped(0.5).get(), 0.5);
        assert_eq!(ConfidenceThreshold::clamped(2.0), ConfidenceThreshold::MAX);
        assert_eq!(ConfidenceThreshold::clamped(-1.0), ConfidenceThreshold::MIN);
        assert_eq!(
            ConfidenceThreshold::clamped(f32::NAN),
            ConfidenceThreshold::MIN
        );
    }

    #[test]
    fn passes_at_or_above_threshold() {
        let t = ConfidenceThreshold::clamped(0.5);
        assert!(t.passes(Confidence::clamped(0.5)));
        assert!(t.passes(Confidence::clamped(0.9)));
        assert!(!t.passes(Confidence::clamped(0.4)));
    }
}
