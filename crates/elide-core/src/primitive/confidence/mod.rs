//! Confidence scores and the thresholds they are compared against.
//!
//! [`Confidence`] is a *produced* score; [`ConfidenceThreshold`] is a
//! *configured* cutoff. Both are range-checked newtypes constrained to
//! `0.0..=1.0`, kept distinct so the two cannot be confused at a call site.

mod threshold;

use std::fmt;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

pub use self::threshold::ConfidenceThreshold;
use super::{FixedScale, Multiplier};
use crate::audit::AuditHash;

/// How sure a detection is: a score in the closed range `0.0..=1.0`.
///
/// Carried by every provenance [`AuditEvent`] (the `before`/`after` of a
/// recognition, fusion, or calibration) and by the effective confidence of an
/// [`Entity`]. The newtype enforces the range at construction so no downstream
/// code has to defend against values outside `[0, 1]`.
///
/// Distinct from [`ConfidenceThreshold`] so the two cannot be confused at a
/// call site: a score is *produced* by detection, a threshold is a *cutoff*
/// configured to filter scores. Compare the two with
/// [`ConfidenceThreshold::passes`].
///
/// Stored in whole millionths, the steps an audit hash covers, so a score
/// verifies after a trip through any serialized form. A score made from an
/// `f32` is rounded to the nearest step.
///
/// [`AuditEvent`]: crate::audit::AuditEvent
/// [`Entity`]: crate::entity::Entity
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, AuditHash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "f32", into = "f32"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(with = "f32"))]
#[cfg_attr(
    feature = "schema",
    schemars(description = "How sure a detection is: a score from 0 to 1.\n\
        \n\
        Every audit event carries the entity's score after it, and an entity carries \
        its effective score. A score is produced by detection, unlike a threshold, \
        which is a configured cutoff that scores are compared to.")
)]
pub struct Confidence(u32);

impl Confidence {
    /// Sensible default score, `0.35`.
    ///
    /// The score to assign a detection that carries none of its own (e.g. a
    /// backend span with no model probability). Mirrors
    /// [`ConfidenceThreshold::BASELINE`]: a weak-but-plausible level that sits
    /// at the default acceptance cutoff, for a later layer to confirm or drop.
    ///
    /// [`ConfidenceThreshold::BASELINE`]: super::ConfidenceThreshold::BASELINE
    pub const BASELINE: Self = Self(350_000);
    /// Maximum score, `1.0`; full confidence.
    pub const MAX: Self = Self(1_000_000);
    /// Minimum score, `0.0`; no confidence.
    pub const MIN: Self = Self(0);

    /// Construct a score, returning [`None`] if the value is outside
    /// `0.0..=1.0` or not finite.
    pub const fn new(score: f32) -> Option<Self> {
        if is_unit_interval(score) {
            Some(Self(FixedScale::MICROS.nearest(score as f64) as u32))
        } else {
            None
        }
    }

    /// Construct a score, clamping out-of-range values into `[0, 1]`.
    ///
    /// NaN clamps to [`Confidence::MIN`]; an infinity clamps to the bound on
    /// its side.
    pub fn clamped(score: f32) -> Self {
        if score.is_nan() {
            Self::MIN
        } else {
            Self(FixedScale::MICROS.nearest(f64::from(score.clamp(0.0, 1.0))) as u32)
        }
    }

    /// Score as a bare `f32`.
    pub const fn get(self) -> f32 {
        self.0 as f32 / FixedScale::MICROS.steps_per_unit() as f32
    }

    /// The score in whole millionths, the steps it is stored and hashed as.
    pub(crate) const fn micros(self) -> u32 {
        self.0
    }

    /// Add `delta` to the score, saturating at the `[0, 1]` bounds.
    ///
    /// `0.95 + 0.35` yields `1.0`, not an out-of-range value. Used by
    /// confidence-lifting steps such as context boosting.
    pub fn saturating_add(self, delta: f32) -> Self {
        Self::clamped(self.get() + delta)
    }

    /// Multiply the score by `factor`, saturating at the `[0, 1]` bounds.
    ///
    /// `0.9 * 1.2` yields `1.0`, not an out-of-range value. Used by
    /// score-scaling steps such as calibration. The product is taken on the
    /// stored steps, so it is exact up to the final rounding:
    ///
    /// ```
    /// use elide_core::primitive::{Confidence, Multiplier};
    ///
    /// let score = Confidence::new(0.9).unwrap();
    /// let scaled = score.saturating_mul(Multiplier::new(0.5).unwrap());
    /// assert_eq!(scaled, Confidence::new(0.45).unwrap());
    /// ```
    pub fn saturating_mul(self, factor: Multiplier) -> Self {
        // At most 1e6 * 1e12 steps, well inside a u64.
        let max = u64::from(Self::MAX.0);
        let rounded = (u64::from(self.0) * factor.micros() + max / 2) / max;
        Self(rounded.min(max) as u32)
    }
}

#[cfg(feature = "serde")]
impl TryFrom<f32> for Confidence {
    type Error = &'static str;

    fn try_from(score: f32) -> Result<Self, Self::Error> {
        Self::new(score).ok_or("confidence out of range 0.0..=1.0")
    }
}

impl From<Confidence> for f32 {
    fn from(score: Confidence) -> Self {
        score.get()
    }
}

impl fmt::Display for Confidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.3}", self.get())
    }
}

/// Whether `value` is finite and within `0.0..=1.0`.
pub(crate) const fn is_unit_interval(value: f32) -> bool {
    value.is_finite() && value >= 0.0 && value <= 1.0
}
