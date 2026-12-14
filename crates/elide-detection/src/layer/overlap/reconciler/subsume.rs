//! The [`Subsume`] reconciler.

use elide_core::Component;
use elide_core::entity::Entity;
use elide_core::modality::{Modality, ModalityLocation, Overlap};
use elide_core::primitive::ComponentId;

use super::{Disposition, Reconciler, Structural, Winner};

/// Drops a nested entity its container subsumes, and passes every other pair
/// to the reconciler it wraps.
///
/// A contained entity is subsumed when it is weaker than its container by at
/// least `margin` (`inner + margin <= outer`): it is dropped in the container's
/// favor, and the container covers it. With the default margin of `0`, that is
/// any contained entity no more confident than its container (`British` inside
/// `British Pound`); a wider margin keeps nestings of close confidence (a
/// postal code inside an address) for the wrapped reconciler to decide. The
/// container is never dropped for a nesting: that would leave its text outside
/// the contained span uncovered.
///
/// Two entities over the same extent are not a nesting, and go to the wrapped
/// reconciler, as does every pair that is not subsumed.
///
/// Like the other decorators, it takes the wrapped reconciler's identity, so
/// the layer it runs in keeps that name. A pair it subsumes records `subsume`
/// as the component that resolved it.
///
/// The margin is expected to be `0` or more: a negative one drops a contained
/// entity up to that much *more* confident than its container.
///
/// ```ignore
/// Subsume::new(Structural::standard()).with_margin(0.25)
/// ```
#[derive(Debug, Clone, Copy, Component)]
pub struct Subsume<R> {
    /// How much weaker than its container a contained entity must be to be
    /// dropped.
    margin: f32,
    /// What decides every pair this does not.
    #[component(delegate)]
    reconciler: R,
}

impl<R> Subsume<R> {
    /// Subsume nested entities no more confident than their container, and
    /// pass every other pair to `reconciler`.
    pub fn new(reconciler: R) -> Self {
        Self {
            margin: 0.0,
            reconciler,
        }
    }

    /// Set the margin: a contained entity is dropped only when it is weaker than
    /// its container by at least this much (`inner + margin <= outer`).
    #[must_use]
    pub fn with_margin(mut self, margin: f32) -> Self {
        self.margin = margin;
        self
    }
}

impl Default for Subsume<Structural> {
    /// A standard [`Structural`] reconciler, subsuming at a margin of `0`.
    fn default() -> Self {
        Self::new(Structural::standard())
    }
}

impl<M, R> Reconciler<M> for Subsume<R>
where
    M: Modality,
    R: Reconciler<M>,
{
    fn decide(&self, a: &Entity<M>, b: &Entity<M>) -> Disposition {
        self.decide_attributed(a, b).0
    }

    fn decide_attributed(&self, a: &Entity<M>, b: &Entity<M>) -> (Disposition, ComponentId) {
        let subsumed = |inner: &Entity<M>, outer: &Entity<M>| {
            inner.confidence().get() + self.margin <= outer.confidence().get()
        };
        let overlap = a.location().overlap(b.location());
        // Each containing the other is the same extent, not a nesting.
        let same_extent =
            overlap == Overlap::Contains && b.location().overlap(a.location()) == Overlap::Contains;
        let winner = match overlap {
            Overlap::Contains if !same_extent && subsumed(b, a) => Winner::First,
            Overlap::ContainedBy if subsumed(a, b) => Winner::Second,
            _ => return self.reconciler.decide_attributed(a, b),
        };
        (
            Disposition::Resolve { winner },
            ComponentId::new("subsume", env!("CARGO_PKG_VERSION")),
        )
    }
}
