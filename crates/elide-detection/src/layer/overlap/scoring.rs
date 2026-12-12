//! The [`Scoring`] trait, how fusion pools confidence, and its impls.

use elide_core::Component;
use elide_core::primitive::Confidence;

/// How a fused cluster's confidences pool into the fused finding's score.
///
/// The `S` parameter of [`FuseLayer`]. Some scorings *pick* an existing score
/// ([`MaxConfidence`]), others *compute* a new one ([`NoisyOrConfidence`]); the
/// trait abstracts over both. The crate ships [`MaxConfidence`] (the default)
/// and [`NoisyOrConfidence`]; a consumer can implement their own. The layer
/// folds the score over every member of a cluster, so a scoring must be
/// associative and commutative for the result not to depend on the members'
/// order (both shipped scorings are).
///
/// A scoring is a [`Component`]: its [`id`] is recorded on the fusion event,
/// and names the [`FuseLayer`] it runs in.
///
/// [`FuseLayer`]: super::FuseLayer
/// [`id`]: Component::id
pub trait Scoring: Component + Send + Sync {
    /// Combine two confidences into the merged score.
    fn score(&self, a: Confidence, b: Confidence) -> Confidence;
}

/// `max(a, b)`: a fused finding is as confident as its most confident member.
///
/// The conservative default: corroboration never *lowers* the score, and a
/// single strong witness carries the cluster. The merged confidence is one
/// recognizer's existing score, so it assumes nothing about the members being
/// independent or their scores being comparable probabilities. Associative.
#[derive(Debug, Clone, Copy, Default, Component)]
#[component(name = "max")]
pub struct MaxConfidence;

impl Scoring for MaxConfidence {
    fn score(&self, a: Confidence, b: Confidence) -> Confidence {
        if a >= b { a } else { b }
    }
}

/// Noisy-OR of two scores, `1 − (1 − a)(1 − b)`: agreement raises confidence.
///
/// Treats recognizers as independent witnesses, each adds evidence, so the
/// fused score is monotonic in the number of agreeing detectors and can exceed
/// any single one. Sound *only* when the members really are independent and
/// their scores are calibrated probabilities; correlated detectors (two regexes
/// for the same pattern) inflate the score. Per-recognizer reliability is *not*
/// a fusion concern, scale individual recognizers' scores beforehand with a
/// [`Calibrated`]. Associative, so it composes consistently across a cluster of
/// three or more.
///
/// [`Calibrated`]: crate::decorator::calibrated::Calibrated
#[derive(Debug, Clone, Copy, Default, Component)]
#[component(name = "noisy_or")]
pub struct NoisyOrConfidence;

impl Scoring for NoisyOrConfidence {
    fn score(&self, a: Confidence, b: Confidence) -> Confidence {
        let combined = 1.0 - (1.0 - f64::from(a.get())) * (1.0 - f64::from(b.get()));
        Confidence::clamped(combined as f32)
    }
}
