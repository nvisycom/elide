//! Overlapping findings: deciding what happens to entities that overlap.
//!
//! A [`GroupPredicate`] decides *which* entities cluster; two layers then act
//! on the clusters:
//!
//! - [`FuseLayer`] fuses each cluster into one entity, over the union of its
//!   spans, pooling confidence with a [`Scoring`][scoring::Scoring]: the same
//!   finding reported more than once (by default, [`SameLabel`] overlaps).
//! - [`ReconcileLayer`] arbitrates each pair in a cluster with a
//!   [`Reconciler`]: keep both, contest, or resolve to a winner (by default,
//!   [`CrossLabel`] overlaps).
//!
//! The [`Reconciler`]s, [`Structural`], [`Exclusive`], [`Permissive`], and the
//! [`Subsume`] wrapper, sit here at the root. The customization traits live in
//! topic modules: [`group`] (which entities cluster), [`scoring`] (how fusion
//! pools confidences), and [`tiebreaker`] (how a conflict picks a winner).
//!
//! [`SameLabel`]: group::SameLabel
//! [scoring::Scoring]: scoring::Scoring

pub mod group;
pub mod scoring;
pub mod tiebreaker;

mod fold;
mod fuse;
mod reconciler;

use std::collections::HashMap;

use elide_core::Component;
use elide_core::entity::Entity;
use elide_core::modality::Modality;
use elide_core::recognition::Context;

use self::fold::fold;
pub use self::fuse::FuseLayer;
use self::group::{CrossLabel, GroupPredicate};
pub use self::reconciler::{
    Disposition, Exclusive, OnConflict, Permissive, Reconciler, Structural, Subsume, Winner,
};
use super::{Layer, Next, Outcome};

/// One cluster: the indices (into the working `entities`) of entities that
/// single-linkage-grouped together, e.g. three overlapping `EMAIL`s become
/// `[2, 5, 7]`. Clustering works on indices so entities aren't moved or cloned
/// while groups are built and merged.
type Cluster = Vec<usize>;

/// Cluster `entities` by `group`: bucket each (O(1) by `bucket`), then
/// single-linkage by `is_grouped` within its bucket. Every entity lands in
/// exactly one cluster, a lone entity in a cluster of its own.
///
/// The bucket bounds the search: entities with different buckets can never
/// group (the trait law), so an entity only scans clusters sharing its bucket.
/// Within a bucket, overlap does the fine grouping, so one bucket can hold
/// several disjoint clusters (two overlapping emails here, two unrelated ones
/// elsewhere). Bucket iteration order doesn't affect the result: clusters are
/// independent, and each layer rebuilds its output in entity order.
fn cluster<M, G>(group: &G, entities: &[Entity<M>]) -> Vec<Cluster>
where
    M: Modality,
    G: GroupPredicate<M>,
{
    let mut buckets: HashMap<G::Bucket, Vec<Cluster>> = HashMap::new();
    for (index, entity) in entities.iter().enumerate() {
        let groups = buckets.entry(group.bucket(entity)).or_default();
        // Join every group this entity links to (single-linkage), merging
        // bridged groups; else start a new one.
        let hit: Vec<usize> = (0..groups.len())
            .filter(|&g| {
                groups[g]
                    .iter()
                    .any(|&other| group.is_grouped(&entities[other], entity))
            })
            .collect();
        match hit.first().copied() {
            None => groups.push(vec![index]),
            Some(first) => {
                groups[first].push(index);
                for &g in hit.iter().skip(1).rev() {
                    let merged = groups.remove(g);
                    groups[first].extend(merged);
                }
            }
        }
    }
    buckets.into_values().flatten().collect()
}

/// The arbitration stage: settles each pair of overlapping, differing findings.
///
/// It clusters overlapping entities, then disposes of each pair with a
/// [`Reconciler`] (keep both, contest, or resolve to a winner).
///
/// Generic over the grouping `G` (by default [`CrossLabel`]: different labels,
/// overlapping) and the reconciler `R` (by default a [`Structural`] wrapped in
/// a [`Subsume`]); see the [module docs]. Each loser is dropped in its winner's
/// favor. The layer is identified by its [`Reconciler`].
///
/// [module docs]: self
#[derive(Debug, Clone, Copy, Default, Component)]
pub struct ReconcileLayer<G = CrossLabel, R = Subsume<Structural>> {
    group: G,
    #[component(delegate)]
    reconciler: R,
}

impl<R> ReconcileLayer<CrossLabel, R> {
    /// A reconcile layer over cross-label overlaps, disposing of each pair with
    /// `reconciler` (typically a [`Structural`]).
    pub fn new(reconciler: R) -> Self {
        Self {
            group: CrossLabel,
            reconciler,
        }
    }
}

impl ReconcileLayer<CrossLabel, Subsume<Structural>> {
    /// Arbitrate cross-label overlaps by how their spans relate (the default):
    /// drop a nested finding no more confident than its container, keep other
    /// nestings, resolve conflicts to the more confident finding.
    pub fn structural() -> Self {
        Self::new(Subsume::default())
    }
}

impl ReconcileLayer<CrossLabel, Exclusive> {
    /// Keep one finding per cross-label overlap, the more confident one.
    pub fn exclusive() -> Self {
        Self::new(Exclusive::highest_confidence())
    }
}

impl ReconcileLayer<CrossLabel, Permissive> {
    /// Keep every cross-label overlap untouched.
    pub fn permissive() -> Self {
        Self::new(Permissive::new())
    }
}

impl<G, R> ReconcileLayer<G, R> {
    /// Cluster by `group` instead: which findings are arbitrated as a pair.
    #[must_use]
    pub fn with_grouping<G2>(self, group: G2) -> ReconcileLayer<G2, R> {
        ReconcileLayer {
            group,
            reconciler: self.reconciler,
        }
    }
}

impl<M, G, R> Layer<M> for ReconcileLayer<G, R>
where
    M: Modality,
    G: GroupPredicate<M>,
    R: Reconciler<M>,
{
    fn apply(&self, entities: Vec<Entity<M>>, _ctx: &Context<'_>, next: Next<'_, M>) -> Outcome<M> {
        let clusters = cluster(&self.group, &entities);
        next.run(fold(&self.reconciler, entities, clusters))
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use elide_core::audit::AuditKind;
    use elide_core::entity::{Entity, LabelRef};
    use elide_core::modality::text::Text;
    use elide_core::primitive::Confidence;

    use super::group::CrossLabel;
    use super::*;
    use crate::layer::Run;

    fn entity(label: &str, span: Range<usize>, conf: f32) -> Entity<Text> {
        Entity::fixture_conf(label, span, Confidence::new(conf).unwrap())
    }

    fn has_kind(entity: &Entity<Text>, f: impl Fn(&AuditKind<Text>) -> bool) -> bool {
        entity.audit().events().iter().any(|e| f(&e.kind))
    }

    fn structural() -> ReconcileLayer<CrossLabel, Subsume<Structural>> {
        ReconcileLayer::structural()
    }

    /// A contained entity more confident than its container is a finding of
    /// its own: keep both.
    #[test]
    fn subsume_keeps_a_more_confident_contained_entity() {
        let entities = vec![
            entity("ADDRESS", 0..30, 0.8),
            entity("POSTAL_CODE", 20..28, 0.9),
        ];
        let out = structural().run(entities);
        assert_eq!(out.kept().len(), 2);
        assert!(out.dropped().is_empty());
    }

    /// A contained entity no more confident than its container is dropped in
    /// its favor, in either order; the container covers it.
    #[test]
    fn subsume_drops_a_contained_entity_no_more_confident() {
        for inner in [0.4, 0.85] {
            let iban = || entity("iban", 0..27, 0.85);
            let prefix = || entity("drivers_license", 0..4, inner);
            for entities in [vec![iban(), prefix()], vec![prefix(), iban()]] {
                let layer = structural();
                let out = layer.run(entities);
                let [kept] = out.kept() else {
                    panic!("one survivor: {:?}", out.kept());
                };
                assert_eq!(*kept.label(), LabelRef::new("iban"));
                let [dropped] = out.dropped() else {
                    panic!("one drop: {:?}", out.dropped());
                };
                assert_eq!(crate::layer::winner(dropped), Some(kept.id()));
                assert_eq!(dropped.audit().dropped().expect("dropped").by, layer.id());
            }
        }
    }

    /// The default layer keeps the structural reconciler's name, and each
    /// decision names the component that made it: a nesting drop `subsume`, a
    /// true conflict `structural`.
    #[test]
    fn each_decision_names_its_decider() {
        let layer = structural();
        assert_eq!(layer.id().name, "structural");
        let entities = vec![
            entity("currency", 0..13, 0.4),
            entity("nationality", 0..7, 0.4),
            entity("PERSON_NAME", 20..32, 0.9),
            entity("ORGANIZATION", 20..32, 0.7),
        ];
        let out = layer.run(entities);
        let resolved_by = |label: &str| {
            let winner = out
                .kept()
                .iter()
                .find(|e| *e.label() == LabelRef::new(label))
                .expect("a winner");
            winner
                .audit()
                .events()
                .iter()
                .find_map(|e| match &e.kind {
                    AuditKind::Resolved(c) => Some(c.resolved_by.name.clone()),
                    _ => None,
                })
                .expect("a resolution")
        };
        assert_eq!(resolved_by("currency"), "subsume");
        assert_eq!(resolved_by("PERSON_NAME"), "structural");
    }

    /// A term inside a longer term of another label at the same confidence
    /// (`British` inside `British Pound`) is not a finding of its own.
    #[test]
    fn subsume_drops_a_term_inside_a_longer_term() {
        let entities = vec![
            entity("nationality", 0..7, 0.4),
            entity("currency", 0..13, 0.4),
        ];
        let out = structural().run(entities);
        assert_eq!(out.kept().len(), 1);
        assert_eq!(*out.kept()[0].label(), LabelRef::new("currency"));
    }

    /// A wider margin keeps a nesting of close confidence, and still drops one
    /// at the margin, inclusively.
    #[test]
    fn subsume_keeps_a_nesting_within_its_margin() {
        let layer = ReconcileLayer::new(Subsume::default().with_margin(0.25));
        let close = vec![
            entity("ADDRESS", 0..30, 0.8),
            entity("POSTAL_CODE", 20..28, 0.7),
        ];
        assert_eq!(layer.run(close).kept().len(), 2);
        let apart = vec![
            entity("payment_card", 0..17, 0.65),
            entity("postal_code", 5..11, 0.40), // 0.40 + 0.25 == 0.65
        ];
        let out = layer.run(apart);
        assert_eq!(out.kept().len(), 1);
        assert_eq!(*out.kept()[0].label(), LabelRef::new("payment_card"));
    }

    /// Bare, the structural reconciler keeps every nesting.
    #[test]
    fn structural_keeps_nested() {
        let entities = vec![
            entity("currency", 0..13, 0.4),
            entity("nationality", 0..7, 0.4),
        ];
        let out = ReconcileLayer::new(Structural::standard()).run(entities);
        assert_eq!(out.kept().len(), 2);
        assert!(out.dropped().is_empty());
    }

    /// Subsumption is not a conflict: a reviewing reconciler still drops a
    /// subsumed nesting rather than contesting it.
    #[test]
    fn subsume_resolves_a_nesting_when_reviewing() {
        let entities = vec![
            entity("currency", 0..13, 0.4),
            entity("nationality", 0..7, 0.4),
        ];
        let layer = ReconcileLayer::new(Subsume::new(Structural::standard().reviewing()));
        let out = layer.run(entities);
        assert_eq!(out.kept().len(), 1);
        assert_eq!(*out.kept()[0].label(), LabelRef::new("currency"));
        assert_eq!(out.dropped().len(), 1);
    }

    /// A near-coincident cross-label overlap is a true conflict: the winner
    /// survives and records the loser by id; the loser is dropped in the
    /// winner's favor.
    #[test]
    fn structural_resolves_true_conflict() {
        let (person, org) = (
            entity("PERSON_NAME", 0..12, 0.9),
            entity("ORGANIZATION", 2..14, 0.7),
        );
        let (person_id, org_id) = (person.id(), org.id());
        let layer = structural();
        let out = layer.run(vec![person, org]);

        let [winner] = out.kept() else {
            panic!("one survivor: {:?}", out.kept());
        };
        assert_eq!(winner.id(), person_id);
        assert!(has_kind(winner, |k| matches!(
            k,
            AuditKind::Resolved(c) if c.competing_id == org_id
                && c.competing_label == LabelRef::new("ORGANIZATION")
                && c.resolved_by == layer.id()
        )));

        let [loser] = out.dropped() else {
            panic!("one drop: {:?}", out.dropped());
        };
        assert_eq!(loser.id(), org_id);
        assert_eq!(crate::layer::winner(loser), Some(person_id));
    }

    /// A winner that later loses to a third entity still records its own win:
    /// each loser names the entity that beat it, so the chain reads whole.
    #[test]
    fn exclusive_chains_each_loser_to_its_winner() {
        let (strong, middle, weak) = (
            entity("IBAN", 0..12, 0.9),
            entity("PERSON_NAME", 0..12, 0.6),
            entity("ORGANIZATION", 0..12, 0.3),
        );
        let ids = (strong.id(), middle.id(), weak.id());
        // `middle` meets `weak` first, then loses to `strong`.
        let out = ReconcileLayer::exclusive().run(vec![middle, weak, strong]);

        assert_eq!(out.kept().len(), 1);
        assert_eq!(out.kept()[0].id(), ids.0);
        let dropped = |id| {
            out.dropped()
                .iter()
                .find(|entity| entity.id() == id)
                .expect("dropped")
        };
        assert_eq!(crate::layer::winner(dropped(ids.1)), Some(ids.0));
        assert_eq!(crate::layer::winner(dropped(ids.2)), Some(ids.1));
        assert!(has_kind(dropped(ids.1), |k| matches!(
            k,
            AuditKind::Resolved(c) if c.competing_id == ids.2
        )));
    }

    /// With `OnConflict::Contest`, a true conflict keeps BOTH, each flagged
    /// contested against the other, nothing dropped.
    #[test]
    fn structural_contests_when_reviewing() {
        let entities = vec![
            entity("PERSON_NAME", 0..12, 0.9),
            entity("ORGANIZATION", 2..14, 0.7),
        ];
        let layer = ReconcileLayer::new(Structural::standard().reviewing());
        let out = layer.run(entities);
        assert_eq!(out.kept().len(), 2, "contest keeps both");
        assert!(out.dropped().is_empty());
        let (a, b) = (&out.kept()[0], &out.kept()[1]);
        for (entity, other) in [(a, b), (b, a)] {
            assert!(has_kind(entity, |k| matches!(
                k,
                AuditKind::Contested(c) if c.competing_id == other.id()
                    && c.flagged_by == layer.id()
            )));
        }
    }

    /// Two labels on exactly the same span are a true conflict, not a nesting:
    /// the more confident wins whichever comes first, however close the two.
    #[test]
    fn structural_resolves_identical_spans_in_either_order() {
        for (weak, strong) in [(0.5, 0.9), (0.8, 0.9)] {
            let person = || entity("PERSON_NAME", 0..12, weak);
            let org = || entity("ORGANIZATION", 0..12, strong);
            for entities in [vec![person(), org()], vec![org(), person()]] {
                let out = structural().run(entities);
                assert_eq!(out.kept().len(), 1);
                assert_eq!(*out.kept()[0].label(), LabelRef::new("ORGANIZATION"));
                assert!(has_kind(&out.kept()[0], |k| matches!(
                    k,
                    AuditKind::Resolved(c) if c.competing_label == LabelRef::new("PERSON_NAME")
                )));
            }
        }
    }

    /// Reviewing contests two labels on exactly the same span, however close
    /// their confidences.
    #[test]
    fn structural_contests_identical_spans_when_reviewing() {
        let entities = vec![
            entity("PERSON_NAME", 0..12, 0.8),
            entity("ORGANIZATION", 0..12, 0.7),
        ];
        let layer = ReconcileLayer::new(Structural::standard().reviewing());
        let out = layer.run(entities);
        assert_eq!(out.kept().len(), 2);
        for e in out.kept() {
            assert!(has_kind(e, |k| matches!(k, AuditKind::Contested(_))));
        }
    }

    /// `Permissive` keeps every cross-label overlap untouched (Presidio-style).
    #[test]
    fn permissive_keeps_everything() {
        let entities = vec![
            entity("PERSON_NAME", 0..12, 0.9),
            entity("ORGANIZATION", 2..14, 0.7),
        ];
        let out = ReconcileLayer::permissive().run(entities);
        assert_eq!(out.kept().len(), 2);
        assert!(out.dropped().is_empty());
    }
}
