//! The [`Structural`] reconciler and its [`OnConflict`] knob.

use elide_core::Component;
use elide_core::entity::Entity;
use elide_core::modality::{Modality, ModalityLocation, Overlap};

use super::super::tiebreaker::{HighestConfidence, Tiebreaker};
use super::{Disposition, Reconciler, Winner};

/// How a [`Structural`] reconciler disposes of a *true* conflict.
///
/// A true conflict is two confident, near-coincident, differently-labelled
/// findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnConflict {
    /// Pick a winner with the tiebreaker; drop and record the loser. Clean,
    /// machine-decided output.
    #[default]
    Resolve,
    /// Keep both, flag them contested, and defer to the human edit step.
    Contest,
}

/// The default, structure-aware reconciler: nesting, subsumption, conflict.
///
/// Reads the geometric relationship between the two locations rather than
/// treating every overlap as a contest:
/// - **Nesting**, one location strictly inside the other (a postal code within
///   an address): a legitimate hierarchy → keep both, *unless* the contained
///   entity is weaker than its container by at least `margin`
///   (`inner + margin <= outer`), a subsumed junk match that loses.
/// - **Incidental overlap**, they overlap but their [intersection-over-union]
///   is below `threshold`: two distinct findings that merely touch → keep both.
/// - **Near-coincident**, the same extent or an IoU at or above `threshold`:
///   two recognizers claiming substantially the same span with different
///   labels, a true conflict → resolved with the tiebreaker, or, after
///   [`reviewing`], contested for human review.
///
/// [intersection-over-union]: elide_core::modality::Overlap::Crossing
/// [`reviewing`]: Structural::reviewing
#[derive(Debug, Clone, Copy, Component)]
#[component(name = "structural")]
pub struct Structural<T = HighestConfidence> {
    /// The IoU at or above which a non-nested overlap counts as a conflict
    /// rather than two distinct findings.
    threshold: f32,
    /// The confidence margin within which a *contained* entity is kept as a
    /// real nesting; a contained entity weaker than its container by at least
    /// this margin (`inner + margin <= container`) is subsumed and dropped.
    margin: f32,
    /// How a true conflict is settled.
    tiebreaker: T,
    /// Whether a true conflict is auto-resolved or surfaced for review.
    on_conflict: OnConflict,
}

impl Structural<HighestConfidence> {
    /// The default: IoU threshold `0.5`, nesting margin `0.25`, ties to the
    /// higher confidence, true conflicts auto-resolved.
    ///
    /// Tune it with the `with_*` builders:
    ///
    /// ```ignore
    /// Structural::standard()
    ///     .with_threshold(0.7)
    ///     .reviewing(); // surface true conflicts for human review
    /// ```
    pub fn standard() -> Self {
        Self {
            threshold: 0.5,
            margin: 0.25,
            tiebreaker: HighestConfidence,
            on_conflict: OnConflict::Resolve,
        }
    }
}

impl Default for Structural<HighestConfidence> {
    fn default() -> Self {
        Self::standard()
    }
}

impl<T> Structural<T> {
    /// Set the IoU at or above which a non-nested overlap is a conflict.
    #[must_use]
    pub fn with_threshold(mut self, threshold: f32) -> Self {
        self.threshold = threshold;
        self
    }

    /// Set the nesting margin: a contained entity weaker than its container by
    /// at least this margin (`inner + margin <= container`) is subsumed.
    #[must_use]
    pub fn with_margin(mut self, margin: f32) -> Self {
        self.margin = margin;
        self
    }

    /// Replace the tiebreaker that settles a resolved conflict, consuming and
    /// returning `self` (the tiebreaker type changes).
    #[must_use]
    pub fn with_tiebreaker<T2>(self, tiebreaker: T2) -> Structural<T2> {
        Structural {
            threshold: self.threshold,
            margin: self.margin,
            tiebreaker,
            on_conflict: self.on_conflict,
        }
    }

    /// Auto-resolve true conflicts with the tiebreaker (the default).
    #[must_use]
    pub fn resolving(mut self) -> Self {
        self.on_conflict = OnConflict::Resolve;
        self
    }

    /// Surface true conflicts for the human edit step instead of auto-resolving
    /// them.
    #[must_use]
    pub fn reviewing(mut self) -> Self {
        self.on_conflict = OnConflict::Contest;
        self
    }
}

impl<M, T> Reconciler<M> for Structural<T>
where
    M: Modality,
    T: Tiebreaker<M>,
{
    fn decide(&self, a: &Entity<M>, b: &Entity<M>) -> Disposition {
        // A contained span weaker than its container by at least `margin` is
        // subsumed noise, a junk sub-match inside a larger entity (a digit run
        // inside a payment card, say); the container wins. A contained span
        // within `margin` of its container is a legitimate hierarchy (a postal
        // code inside an address), keep both. The comparison is inclusive so a
        // difference of exactly `margin` subsumes rather than slipping through.
        let subsumed = |inner: &Entity<M>, outer: &Entity<M>| {
            inner.confidence().get() + self.margin <= outer.confidence().get()
        };
        let overlap = a.location().overlap(b.location());
        // Each containing the other is the same extent, which `overlap` reports
        // as a containment: two labels claiming exactly one span, the plainest
        // conflict, not a nesting.
        if overlap == Overlap::Contains && b.location().overlap(a.location()) == Overlap::Contains {
            return self.settle(a, b);
        }
        match overlap {
            // `b` is inside `a`.
            Overlap::Contains if subsumed(b, a) => Disposition::Resolve {
                winner: Winner::First,
            },
            // `a` is inside `b`.
            Overlap::ContainedBy if subsumed(a, b) => Disposition::Resolve {
                winner: Winner::Second,
            },
            // A legitimate nesting, or two distinct findings that merely touch
            // (IoU below the threshold): keep both.
            Overlap::Disjoint | Overlap::Contains | Overlap::ContainedBy => Disposition::KeepBoth,
            Overlap::Crossing { iou } if iou < self.threshold => Disposition::KeepBoth,
            // Substantially the same span: a true conflict.
            Overlap::Crossing { .. } => self.settle(a, b),
        }
    }
}

impl<T> Structural<T> {
    /// Settle a true conflict per `on_conflict`: resolve with the tiebreaker,
    /// or contest for review.
    fn settle<M>(&self, a: &Entity<M>, b: &Entity<M>) -> Disposition
    where
        M: Modality,
        T: Tiebreaker<M>,
    {
        match self.on_conflict {
            OnConflict::Contest => Disposition::Contest,
            OnConflict::Resolve => Disposition::Resolve {
                winner: if self.tiebreaker.keeps_first(a, b) {
                    Winner::First
                } else {
                    Winner::Second
                },
            },
        }
    }
}
