//! The [`Layer`] pipeline: post-detection stages that reshape and prune the
//! working entity set.
//!
//! Recognizers emit entities independently; these [`Layer`]s reshape and prune
//! them. They are composed onto an [`Analyzer`], which runs them in order after
//! detection. The shipped stages, in their usual order:
//!
//! 1. [`overlap`], decide what happens to overlapping entities: cluster them
//!    ([`GroupPredicate`]), fuse each cluster of the same finding
//!    ([`FuseLayer`]), and arbitrate cross-label pairs ([`Reconciler`]): keep,
//!    contest, or resolve.
//! 2. [`filter`], drop entities below a confidence threshold.
//!
//! A recognizer whose scores run differently from the others' is calibrated
//! before any layer, by wrapping it in a [`Calibrated`].
//!
//! Each stage implements [`Layer`], a middleware over the rest of the stack: it
//! records its decisions in a [`LayerOutput`], hands them to [`Next`], which
//! runs the layers after it on what it kept, and returns the [`Outcome`] that
//! comes back. Stages are pure and synchronous, reached through their
//! submodules (e.g. [`overlap::ReconcileLayer`]).
//!
//! [`Analyzer`]: crate::Analyzer
//! [`GroupPredicate`]: overlap::group::GroupPredicate
//! [`FuseLayer`]: overlap::FuseLayer
//! [`Reconciler`]: overlap::Reconciler
//! [`Calibrated`]: crate::decorator::calibrated::Calibrated

mod chain;
pub mod filter;
pub mod overlap;

use elide_core::Component;
use elide_core::entity::Entity;
use elide_core::modality::Modality;
use elide_core::recognition::Context;
use uuid::Uuid;

pub(crate) use self::chain::run_stack;
pub use self::chain::{Next, Outcome};

/// What one [`Layer`] decided per entity: kept, rejected, or superseded.
///
/// A layer records each decision with [`keep`], [`reject`], or [`supersede`],
/// and hands the output to [`Next::run`], which threads the kept entities into
/// the next layer and records a [`Dropped`] event naming the layer on each of
/// the rest.
///
/// [`Dropped`]: elide_core::audit::detection::Dropped
/// [`keep`]: Self::keep
/// [`reject`]: Self::reject
/// [`supersede`]: Self::supersede
#[derive(Debug)]
pub struct LayerOutput<M: Modality> {
    /// Entities that survived the layer.
    pub(crate) kept: Vec<Entity<M>>,
    /// Entities the layer removed, each with the entity that took its place, if
    /// any.
    pub(crate) dropped: Vec<(Entity<M>, Option<Uuid>)>,
}

impl<M: Modality> LayerOutput<M> {
    /// No decision yet.
    pub fn new() -> Self {
        Self {
            kept: Vec::new(),
            dropped: Vec::new(),
        }
    }

    /// Keep `entity`, passing it on to the next layer.
    pub fn keep(&mut self, entity: Entity<M>) {
        self.kept.push(entity);
    }

    /// Drop `entity` outright.
    pub fn reject(&mut self, entity: Entity<M>) {
        self.dropped.push((entity, None));
    }

    /// Drop `entity` in favor of the entity `winner`.
    pub fn supersede(&mut self, entity: Entity<M>, winner: Uuid) {
        self.dropped.push((entity, Some(winner)));
    }

    /// The entities kept so far.
    pub fn kept(&self) -> &[Entity<M>] {
        &self.kept
    }

    /// The entities dropped so far, each with the entity that took its place,
    /// if any.
    pub fn dropped(&self) -> &[(Entity<M>, Option<Uuid>)] {
        &self.dropped
    }
}

impl<M: Modality> Default for LayerOutput<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: Modality> From<Vec<Entity<M>>> for LayerOutput<M> {
    /// Every one of `entities` kept, as a layer that decides nothing passes
    /// them on.
    fn from(entities: Vec<Entity<M>>) -> Self {
        Self {
            kept: entities,
            dropped: Vec::new(),
        }
    }
}

/// One stage of the layer pipeline: a middleware over the layers after it.
///
/// A layer takes the working set of entities and decides each one's fate in a
/// [`LayerOutput`], then hands it to [`Next::run`], which runs the rest of the
/// stack on what it kept and returns their [`Outcome`]; a layer that only acts
/// on that outcome passes the entities on as they are. Stages are **pure and
/// synchronous**, they operate over a `Vec<Entity<M>>` in memory with no I/O,
/// so unlike recognition there is no async here. They see the request's
/// [`Context`], as recognizers do.
///
/// Concrete layers: [`FuseLayer`] (fuse each cluster of the same finding),
/// [`ReconcileLayer`] (keep, contest, or resolve each overlapping pair),
/// [`SubsumeLayer`] (drop a finding nested in one that subsumes it),
/// [`ThresholdLayer`] (drop by confidence), [`DiscardLayer`] (leave drops out
/// of the analysis), and [`CatalogLayer`] (drop what the request did not ask
/// for), which the analyzer runs innermost, after every other.
///
/// A layer is a [`Component`]: its [`id`] names it on everything it drops.
///
/// ```ignore
/// impl<M: Modality> Layer<M> for MinLength {
///     fn apply(&self, entities: Vec<Entity<M>>, _ctx: &Context<'_>, next: Next<'_, M>) -> Outcome<M> {
///         let mut output = LayerOutput::new();
///         for entity in entities {
///             if self.long_enough(&entity) { output.keep(entity) } else { output.reject(entity) }
///         }
///         next.run(output)
///     }
/// }
/// ```
///
/// [`FuseLayer`]: overlap::FuseLayer
/// [`ReconcileLayer`]: overlap::ReconcileLayer
/// [`SubsumeLayer`]: overlap::SubsumeLayer
/// [`ThresholdLayer`]: filter::ThresholdLayer
/// [`CatalogLayer`]: filter::CatalogLayer
/// [`DiscardLayer`]: filter::DiscardLayer
/// [`id`]: Component::id
pub trait Layer<M: Modality>: Component + Send + Sync {
    /// Decide the fate of each of `entities` in the request `ctx`, and run the
    /// layers after it, `next`, on what it keeps.
    fn apply(&self, entities: Vec<Entity<M>>, ctx: &Context<'_>, next: Next<'_, M>) -> Outcome<M>;
}

#[cfg(test)]
pub(crate) use self::testing::{Run, winner};

/// Running a layer outside an analyzer, for the layers' unit tests.
#[cfg(test)]
mod testing {
    use elide_core::entity::Entity;
    use elide_core::modality::Modality;
    use elide_core::recognition::{Context, Scope};

    use super::{Layer, Outcome, run_stack};

    /// A layer run outside an analyzer.
    pub(crate) trait Run<M: Modality> {
        /// Apply the layer, alone in its stack, to `entities` under an empty
        /// request.
        fn run(&self, entities: Vec<Entity<M>>) -> Outcome<M> {
            self.run_in(entities, &Scope::new())
        }

        /// Apply the layer, alone in its stack, to `entities` in `scope`.
        fn run_in(&self, entities: Vec<Entity<M>>, scope: &Scope) -> Outcome<M>;
    }

    impl<M: Modality, L: Layer<M>> Run<M> for L {
        fn run_in(&self, entities: Vec<Entity<M>>, scope: &Scope) -> Outcome<M> {
            run_stack(&[self as &dyn Layer<M>], entities, &Context::new(scope))
        }
    }

    /// The entity `dropped` lost to, read off its [`Dropped`] event.
    ///
    /// [`Dropped`]: elide_core::audit::detection::Dropped
    pub(crate) fn winner<M: Modality>(dropped: &Entity<M>) -> Option<uuid::Uuid> {
        dropped.audit().dropped().expect("a drop").superseded_by
    }
}
