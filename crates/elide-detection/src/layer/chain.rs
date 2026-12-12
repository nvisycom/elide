//! [`Next`], the rest of a layer stack, and the [`Outcome`] it settles on.

use std::collections::HashSet;

use elide_core::audit::AuditEvent;
use elide_core::audit::detection::Dropped;
use elide_core::entity::Entity;
use elide_core::modality::Modality;
use elide_core::primitive::ComponentId;
use elide_core::recognition::Context;
use uuid::Uuid;

use super::{Layer, LayerOutput};

/// The layers after the one running, which it hands what it keeps.
///
/// Consumed by [`run`], so a layer runs the rest of the stack
/// once.
///
/// [`run`]: Self::run
pub struct Next<'a, M: Modality> {
    /// The layers still to run, in order.
    rest: &'a [&'a dyn Layer<M>],
    /// The request they run under.
    ctx: &'a Context<'a>,
    /// The layer running, which its drops are recorded as dropped by.
    by: ComponentId,
}

impl<M: Modality> Next<'_, M> {
    /// Run the rest of the stack on what `output` keeps, and add what it
    /// drops, each with a [`Dropped`] event naming the layer running, ahead
    /// of what the rest drops.
    pub fn run(self, output: LayerOutput<M>) -> Outcome<M> {
        let mut outcome = run_stack(self.rest, output.kept, self.ctx);
        let by = self.by;
        let dropped = output
            .dropped
            .into_iter()
            .map(|(mut entity, superseded_by)| {
                let reason = Dropped {
                    by: by.clone(),
                    superseded_by,
                };
                let confidence = entity.confidence();
                entity.record(AuditEvent::new(confidence, reason));
                entity
            });
        outcome.dropped.splice(0..0, dropped);
        outcome
    }
}

/// The [`Outcome`] of running `stack` on `entities` under `ctx`.
///
/// The layer is named here, not by the layer itself, so no layer can misname
/// what it drops.
pub(crate) fn run_stack<M: Modality>(
    stack: &[&dyn Layer<M>],
    entities: Vec<Entity<M>>,
    ctx: &Context<'_>,
) -> Outcome<M> {
    match stack.split_first() {
        Some((layer, rest)) => {
            let next = Next {
                rest,
                ctx,
                by: layer.id(),
            };
            layer.apply(entities, ctx, next)
        }
        None => Outcome {
            kept: entities,
            dropped: Vec::new(),
            discarded: HashSet::new(),
        },
    }
}

/// What a layer stack settled on: what every layer kept, and what any
/// dropped.
///
/// Read-only to the layer it returns to, which decided before it ran the
/// rest: what it keeps went through every layer after it. It can only mark
/// drops to be left out of the analysis ([`discarding`]).
///
/// [`discarding`]: Self::discarding
#[derive(Debug)]
pub struct Outcome<M: Modality> {
    /// What every layer kept: the findings.
    kept: Vec<Entity<M>>,
    /// What the layers dropped, the outermost layer's first, each in the
    /// order dropped, with a [`Dropped`] event naming its layer.
    dropped: Vec<Entity<M>>,
    /// The drops marked to be left out.
    discarded: HashSet<Uuid>,
}

impl<M: Modality> Outcome<M> {
    /// What every layer kept.
    pub fn kept(&self) -> &[Entity<M>] {
        &self.kept
    }

    /// What the layers dropped, those marked to be left out among them.
    pub fn dropped(&self) -> &[Entity<M>] {
        &self.dropped
    }

    /// Mark the drops `which` matches to be left out of the analysis.
    ///
    /// The analysis keeps a marked drop all the same while one it keeps
    /// names it as the entity it lost to, so a drop's winner is always
    /// there: a layer around this one may yet add such a drop.
    #[must_use]
    pub fn discarding(mut self, which: impl Fn(&Entity<M>) -> bool) -> Self {
        let marked = self.dropped.iter().filter(|entity| which(entity));
        self.discarded.extend(marked.map(Entity::id));
        self
    }

    /// The analysis's entities: the findings, then the drops in order, but
    /// those marked that no drop kept names as the entity it lost to.
    pub(crate) fn into_entities(self) -> Vec<Entity<M>> {
        let mut discarded = self.discarded;
        // A drop kept for being named may name another in turn.
        loop {
            let named: HashSet<Uuid> = self
                .dropped
                .iter()
                .filter(|entity| !discarded.contains(&entity.id()))
                .filter_map(|entity| entity.audit().dropped()?.superseded_by)
                .collect();
            let before = discarded.len();
            discarded.retain(|id| !named.contains(id));
            if discarded.len() == before {
                break;
            }
        }
        let mut entities = self.kept;
        entities.extend(
            self.dropped
                .into_iter()
                .filter(|entity| !discarded.contains(&entity.id())),
        );
        entities
    }
}
