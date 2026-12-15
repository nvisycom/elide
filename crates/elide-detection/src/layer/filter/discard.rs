//! [`DiscardLayer`]: leaves what the layers drop out of the analysis.

use elide_core::Component;
use elide_core::entity::Entity;
use elide_core::modality::Modality;
use elide_core::primitive::ComponentId;
use elide_core::recognition::Context;

use super::CatalogLayer;
use crate::layer::{Layer, Next, Outcome};

/// Leaves what the layers inside it drop out of the analysis.
///
/// Without it, a drop is kept suppressed beside the findings. A middleware: it
/// decides nothing itself, and acts on what the layers after it dropped. A drop
/// it leaves out stays all the same while a drop the analysis keeps names it as
/// the entity it lost to, so a loser's trail always names an entity in the
/// analysis.
///
/// Like any layer, it wraps only the layers added after it: what a layer added
/// before it drops is kept. [`all`] leaves out every drop only as the first
/// layer. [`out_of_scope`] covers what the request's catalog drops, which runs
/// after every layer the caller adds, wherever it is added.
///
/// [`all`]: Self::all
/// [`out_of_scope`]: Self::out_of_scope
#[derive(Debug, Clone, Component)]
#[component(name = "discard")]
pub struct DiscardLayer {
    /// The layer whose drops it leaves out; `None` for every layer's.
    by: Option<ComponentId>,
}

impl DiscardLayer {
    /// Leave out everything the layers inside it drop.
    #[must_use]
    pub fn all() -> Self {
        Self { by: None }
    }

    /// Leave out what the layer `by` drops, by its id, version included.
    #[must_use]
    pub fn by(by: ComponentId) -> Self {
        Self { by: Some(by) }
    }

    /// Leave out what `layer` drops.
    #[must_use]
    pub fn of(layer: &impl Component) -> Self {
        Self::by(layer.id())
    }

    /// Leave out what the request's catalog drops: entities of a label the
    /// request does not declare, redacted only if a reviewer confirms one and
    /// the anonymizer has a rule for it (a fallback, say).
    #[must_use]
    pub fn out_of_scope() -> Self {
        Self::of(&CatalogLayer)
    }

    /// Whether `entity`, dropped, is one it leaves out.
    fn matches<M: Modality>(&self, entity: &Entity<M>) -> bool {
        entity
            .audit()
            .dropped()
            .is_some_and(|dropped| self.by.as_ref().is_none_or(|by| dropped.by == *by))
    }
}

impl<M: Modality> Layer<M> for DiscardLayer {
    fn apply(&self, entities: Vec<Entity<M>>, _ctx: &Context<'_>, next: Next<'_, M>) -> Outcome<M> {
        next.run(entities.into())
            .discarding(|dropped| self.matches(dropped))
    }
}
