//! The [`Reconciler`] trait, the *what to do* axis, and the shipped
//! reconcilers.
//!
//! A reconciler decides each grouped pair's fate. The crate ships
//! [`Structural`] (geometry-aware cross-label handling), [`Exclusive`] (one
//! finding per span), and [`Permissive`] (keep every overlap). [`Subsume`]
//! wraps any of them to drop a nested entity its container subsumes. Fusing
//! the same finding is not a reconciler's job but the [`FuseLayer`]'s.
//!
//! [`FuseLayer`]: super::FuseLayer

mod exclusive;
mod permissive;
mod structural;
mod subsume;

use elide_core::Component;
use elide_core::entity::Entity;
use elide_core::modality::Modality;
use elide_core::primitive::ComponentId;

pub use self::exclusive::Exclusive;
pub use self::permissive::Permissive;
pub use self::structural::{OnConflict, Structural};
pub use self::subsume::Subsume;

/// Which of two entities wins a [`Resolve`][Disposition::Resolve]: first or
/// second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Winner {
    /// The first entity wins; the second is dropped.
    First,
    /// The second entity wins; the first is dropped.
    Second,
}

/// What to do with two grouped entities, the *what* axis of reconciliation.
///
/// The single outcome a [`Reconciler`] returns for a pair. The layer folds
/// these over a cluster: drops take effect first, then contests flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Both entities survive, unflagged, a legitimate co-existence (a nesting,
    /// or two distinct findings that merely touch).
    KeepBoth,
    /// Both entities survive, each flagged *contested* against the other, for a
    /// human to resolve at the edit step. A genuine disagreement the machine
    /// declines to settle.
    Contest,
    /// One entity wins; the loser is dropped in its favor and recorded on the
    /// winner's provenance.
    Resolve {
        /// Which entity wins.
        winner: Winner,
    },
}

/// Decides what happens to two overlapping entities: keep, contest, or resolve.
///
/// The `R` parameter of [`ReconcileLayer`].
///
/// Pairwise: the layer owns clustering and folds the per-pair [`Disposition`]s.
/// The crate ships [`Structural`] (geometry-aware: nesting keeps both, true
/// conflict resolves or contests), [`Exclusive`] (always resolve), and
/// [`Permissive`] (always keep both). [`Subsume`] wraps one: a nested entity
/// its container subsumes resolves to the container. A consumer can supply
/// their own.
///
/// A reconciler is a [`Component`]: its [`id`] names the [`ReconcileLayer`] it
/// runs in, and so every entity that layer drops. The component that decided a
/// pair, from [`decide_attributed`], is recorded on the provenance of the
/// entities it resolved or contested.
///
/// [`ReconcileLayer`]: super::ReconcileLayer
/// [`id`]: Component::id
/// [`decide_attributed`]: Reconciler::decide_attributed
pub trait Reconciler<M: Modality>: Component + Send + Sync {
    /// Decide the disposition of the grouped pair `a`, `b`.
    fn decide(&self, a: &Entity<M>, b: &Entity<M>) -> Disposition;

    /// Decide `a`, `b` as [`decide`] does, with the id of the component that
    /// decided: by default this reconciler's own. A reconciler that wraps
    /// another names, for each pair it passes on, the one that decided it.
    ///
    /// [`decide`]: Reconciler::decide
    fn decide_attributed(&self, a: &Entity<M>, b: &Entity<M>) -> (Disposition, ComponentId) {
        (self.decide(a, b), self.id())
    }
}
