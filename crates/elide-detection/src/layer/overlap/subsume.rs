//! [`SubsumeLayer`]: drop a finding nested in a surviving one it adds nothing
//! to.

use elide_core::Component;
use elide_core::entity::{Entity, LabelCatalog};
use elide_core::modality::{Modality, ModalityLocation, Overlap};
use elide_core::recognition::Context;
use uuid::Uuid;

use crate::layer::{Layer, LayerOutput, Next, Outcome};

/// Drops a finding nested in another that subsumes it.
///
/// A contained finding is subsumed when it is weaker than its container by at
/// least `margin` (`inner + margin <= outer`): it is dropped in the container's
/// favor. With the default margin of `0`, that is any contained finding no more
/// confident than its container (`British` inside `British Pound`); a wider
/// margin keeps nestings of close confidence (a postal code inside an address).
/// A contained finding more confident than its container is a finding of its
/// own, and is kept. Two findings over the same extent are not a nesting.
///
/// Only a finding whose label the request's catalog declares contains another,
/// so a finding the caller did not ask for, which the catalog culls later,
/// never takes one they did ask for down with it. An empty catalog narrows
/// nothing.
///
/// Add it after the [`ReconcileLayer`], so a container has already survived
/// its conflicts. Larger findings are settled first, so a finding nested in a
/// subsumed one is weighed against what contains them both.
///
/// Each drop is a judgment that the contained finding is no finding of its
/// own, as a threshold's is that a weak one is none: redaction follows it, and
/// hides the contained text only if it hides the container. Where the judgment
/// is wrong (a real postal code inside an address no rule redacts), the text
/// is left as it is. Without this layer, the anonymizer redacts overlapping
/// findings as one span, with the safest of their operators.
///
/// [`ReconcileLayer`]: super::ReconcileLayer
#[derive(Debug, Clone, Copy, Default, Component)]
#[component(name = "subsume")]
pub struct SubsumeLayer {
    /// How much weaker than its container a contained finding must be to be
    /// dropped.
    margin: f32,
}

impl SubsumeLayer {
    /// Drop contained findings no more confident than their container.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the margin: a contained finding is dropped only when it is weaker
    /// than its container by at least this much (`inner + margin <= outer`).
    /// It is expected to be `0` or more: a negative one drops a contained
    /// finding up to that much *more* confident than its container.
    #[must_use]
    pub fn with_margin(mut self, margin: f32) -> Self {
        self.margin = margin;
        self
    }

    /// Whether `outer`, a finding `catalog` declares, strictly contains
    /// `inner` and subsumes it.
    fn subsumes<M: Modality>(
        &self,
        catalog: &LabelCatalog,
        outer: &Entity<M>,
        inner: &Entity<M>,
    ) -> bool {
        (catalog.is_empty() || catalog.contains(outer.label()))
            // Each containing the other is the same extent, not a nesting.
            && outer.location().overlap(inner.location()) == Overlap::Contains
            && inner.location().overlap(outer.location()) != Overlap::Contains
            && inner.confidence().get() + self.margin <= outer.confidence().get()
    }
}

impl<M: Modality> Layer<M> for SubsumeLayer {
    fn apply(&self, entities: Vec<Entity<M>>, ctx: &Context<'_>, next: Next<'_, M>) -> Outcome<M> {
        // Larger first, so every container is settled before what it contains,
        // and a finding is only ever dropped in favor of one that is kept.
        let mut order: Vec<usize> = (0..entities.len()).collect();
        order.sort_by(|&a, &b| entities[b].location().span_cmp(entities[a].location()));
        let mut container: Vec<Option<Uuid>> = vec![None; entities.len()];
        let mut kept: Vec<&Entity<M>> = Vec::new();
        for index in order {
            let entity = &entities[index];
            match kept
                .iter()
                .find(|outer| self.subsumes(ctx.catalog(), outer, entity))
            {
                Some(outer) => container[index] = Some(outer.id()),
                None => kept.push(entity),
            }
        }

        let mut output = LayerOutput::new();
        for (entity, container) in entities.into_iter().zip(container) {
            match container {
                Some(outer) => output.supersede(entity, outer),
                None => output.keep(entity),
            }
        }
        next.run(output)
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use elide_core::entity::{Entity, Label, LabelRef};
    use elide_core::modality::text::Text;
    use elide_core::primitive::Confidence;
    use elide_core::recognition::Scope;

    use super::*;
    use crate::layer::Run;

    fn entity(label: &str, span: Range<usize>, conf: f32) -> Entity<Text> {
        Entity::stub(label, span).with_confidence(Confidence::new(conf).unwrap())
    }

    fn labels(entities: &[Entity<Text>]) -> Vec<&str> {
        entities.iter().map(|e| e.label().as_str()).collect()
    }

    /// A term inside a longer term at the same confidence (`British` inside
    /// `British Pound`) is dropped in its favor, in either order.
    #[test]
    fn drops_a_contained_finding_no_more_confident() {
        let currency = || entity("currency", 0..13, 0.4);
        let nationality = || entity("nationality", 0..7, 0.4);
        for entities in [
            vec![currency(), nationality()],
            vec![nationality(), currency()],
        ] {
            let out = SubsumeLayer::new().run(entities);
            let [kept] = out.kept() else {
                panic!("one survivor: {:?}", out.kept());
            };
            assert_eq!(*kept.label(), LabelRef::new("currency"));
            let [dropped] = out.dropped() else {
                panic!("one drop: {:?}", out.dropped());
            };
            assert_eq!(crate::layer::winner(dropped), Some(kept.id()));
            assert_eq!(
                dropped.audit().dropped().expect("dropped").by.name,
                "subsume"
            );
        }
    }

    /// A contained finding more confident than its container is kept.
    #[test]
    fn keeps_a_more_confident_contained_finding() {
        let entities = vec![
            entity("ADDRESS", 0..30, 0.8),
            entity("POSTAL_CODE", 20..28, 0.9),
        ];
        let out = SubsumeLayer::new().run(entities);
        assert_eq!(labels(out.kept()), ["ADDRESS", "POSTAL_CODE"]);
    }

    /// A wider margin keeps a nesting of close confidence, and drops one at
    /// the margin, inclusively.
    #[test]
    fn keeps_a_nesting_within_its_margin() {
        let layer = SubsumeLayer::new().with_margin(0.25);
        let close = vec![
            entity("ADDRESS", 0..30, 0.8),
            entity("POSTAL_CODE", 20..28, 0.7),
        ];
        assert_eq!(layer.run(close).kept().len(), 2);
        let apart = vec![
            entity("payment_card", 0..17, 0.65),
            entity("postal_code", 5..11, 0.40), // 0.40 + 0.25 == 0.65
        ];
        assert_eq!(labels(layer.run(apart).kept()), ["payment_card"]);
    }

    /// A finding the catalog does not declare contains nothing: the catalog
    /// would cull it, and the finding it contains with it.
    #[test]
    fn a_container_the_catalog_does_not_declare_subsumes_nothing() {
        let entities = vec![
            entity("iban", 0..27, 0.85),
            entity("drivers_license", 0..4, 0.4),
        ];
        let catalog: LabelCatalog = [Label::new("drivers_license", "driver's license")]
            .into_iter()
            .collect();
        let out = SubsumeLayer::new().run_in(entities, &Scope::new().with_catalog(catalog));
        assert_eq!(labels(out.kept()), ["iban", "drivers_license"]);
    }

    /// Two findings over the same extent are not a nesting.
    #[test]
    fn keeps_findings_over_the_same_extent() {
        let entities = vec![
            entity("PERSON_NAME", 0..12, 0.9),
            entity("ORGANIZATION", 0..12, 0.7),
        ];
        assert_eq!(SubsumeLayer::new().run(entities).kept().len(), 2);
    }

    /// A finding nested in a subsumed one is dropped in favor of the finding
    /// that contains them both, which is kept.
    #[test]
    fn drops_only_in_favor_of_a_kept_finding() {
        let outer = entity("ADDRESS", 0..30, 0.9);
        let outer_id = outer.id();
        let entities = vec![
            entity("POSTAL_CODE", 5..10, 0.5),
            entity("CITY", 0..20, 0.8),
            outer,
        ];
        let out = SubsumeLayer::new().run(entities);
        assert_eq!(labels(out.kept()), ["ADDRESS"]);
        for dropped in out.dropped() {
            assert_eq!(crate::layer::winner(dropped), Some(outer_id));
        }
    }
}
