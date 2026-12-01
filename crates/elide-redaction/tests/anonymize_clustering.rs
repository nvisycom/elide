//! Integration tests for overlap-merge / clustering behaviour on the public
//! [`Anonymizer::anonymize`] path: disjoint entities redact separately,
//! overlapping ones collapse to one redaction over the union span run by the
//! safest operator, transitive chains still coalesce, non-coalescible overlaps
//! stay apart, one operator shared behind an `Arc` serves several rules, and
//! operators chosen at run time attach as trait objects.

mod fixtures;

use std::num::NonZeroU32;
use std::sync::Arc;

use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::text::Text;
use elide_core::recognition::Scope;
use elide_core::redaction::DynOperator;
use elide_redaction::operators::{Remove, Replace};
use elide_redaction::{Anonymizer, Rule};
use fixtures::TextDoc;

/// Disjoint entities each redact separately, the baseline behaviour.
#[tokio::test]
async fn disjoint_entities_redact_separately() {
    let mut doc = TextDoc::new("alice and bob");
    let mut entities = vec![
        Entity::fixture("NAME", 0..5),
        Entity::fixture("NAME", 10..13),
    ];
    Anonymizer::new()
        .with(Rule::fallback(Replace::default()))
        .anonymize(&mut doc, &mut entities, &Scope::default())
        .await
        .unwrap();
    // Both names replaced, the connecting text untouched.
    assert_eq!(doc.text(), "[NAME] and [NAME]");
}

/// Overlapping entities collapse to one redaction over the union span, run by
/// the safest (least-leaky) operator. `Remove` (Irrecoverable) beats `Replace`
/// (Partial).
#[tokio::test]
async fn overlap_merges_under_safest_operator() {
    let mut doc = TextDoc::new("0123456789abc");
    // NAME [0,5) → Replace (Partial); SSN [3,12) → Remove (Irrecoverable).
    let mut entities = vec![Entity::fixture("NAME", 0..5), Entity::fixture("SSN", 3..12)];
    Anonymizer::new()
        .with(Rule::label(LabelRef::new("NAME"), Replace::default()))
        .with(Rule::label(LabelRef::new("SSN"), Remove))
        .anonymize(&mut doc, &mut entities, &Scope::default())
        .await
        .unwrap();

    // One redaction over the union [0,12), by Remove → the bytes are removed
    // (not replaced), leaving only the trailing "c".
    assert_eq!(doc.text(), "c");

    // Both entities record a redaction by the winning operator.
    for entity in &entities {
        let redacted = entity
            .audit()
            .applied_selection()
            .is_some_and(|s| s.operator.name == "remove");
        assert!(redacted, "every member records the erase redaction");
    }
}

/// A transitive chain (A–B overlap, B–C overlap, A–C disjoint) still collapses
/// to one redaction spanning all three.
#[tokio::test]
async fn transitive_overlap_chain_merges() {
    let mut doc = TextDoc::new("0123456789abcdef");
    let mut entities = vec![
        Entity::fixture("A", 0..5),
        Entity::fixture("B", 4..9),
        Entity::fixture("C", 8..13),
    ];
    Anonymizer::new()
        .with(Rule::fallback(Remove))
        .anonymize(&mut doc, &mut entities, &Scope::default())
        .await
        .unwrap();
    // The chain collapses to one erase over the union [0,13), leaving "def".
    assert_eq!(doc.text(), "def");
}

/// Two entities that overlap by byte range but sit on different pages can't
/// coalesce into one span, so they stay separate: each redacts on its own and
/// neither is dropped.
#[tokio::test]
async fn non_coalescible_overlap_stays_separate() {
    let mut doc = TextDoc::new("0123456789");
    // Same range, different page: overlaps() is true (page is ignored) but
    // union() is None, so clustering must keep them apart.
    let full = elide_core::primitive::UnitBoundingBox::new(0.0, 0.0, 1.0, 1.0);
    let mut a = Entity::fixture("A", 0..5);
    a.lift(a.location().clone().with_rects(NonZeroU32::MIN, [full]));
    let mut b = Entity::fixture("B", 0..5);
    b.lift(
        b.location()
            .clone()
            .with_rects(NonZeroU32::new(2).unwrap(), [full]),
    );
    let mut entities = vec![a, b];

    Anonymizer::new()
        .with(Rule::fallback(Remove))
        .anonymize(&mut doc, &mut entities, &Scope::default())
        .await
        .unwrap();

    // The invariant under test is a *clustering* one: non-coalescible entities
    // must not merge into a cluster that then drops a member (see the union
    // `expect` in `anonymize`). It is asserted on the (page-aware) audit trail ,
    // each entity records its own redaction, not on `doc.text()`: the flat
    // `TextDoc` ignores `page`, so page-local write *placement* is out of scope
    // here and would need a page-partitioned double to check.
    for entity in &entities {
        assert!(
            entity.is_redacted(),
            "every entity records its own redaction"
        );
    }
}

/// One operator shared behind an [`Arc`] serves several rules: `Operator` is
/// implemented for `Arc<O>`, so a caller builds it once and hands out clones.
#[tokio::test]
async fn a_shared_operator_serves_several_rules() {
    let mut doc = TextDoc::new("alice bob");
    let remove = Arc::new(Remove);

    let mut entities = vec![
        Entity::fixture("NAME", 0..5),
        Entity::fixture("SECRET", 6..9),
    ];
    Anonymizer::new()
        .with(Rule::label(LabelRef::new("NAME"), Arc::clone(&remove)))
        .with(Rule::label(LabelRef::new("SECRET"), remove))
        .anonymize(&mut doc, &mut entities, &Scope::default())
        .await
        .unwrap();

    // The one operator ran for both rules: both spans erased.
    assert_eq!(doc.text(), " ");
}

/// Operators chosen at run time (as a policy layer would from config) attach
/// as trait objects: a `Box<dyn DynOperator>` and an `Arc<dyn DynOperator>`
/// are each an `Operator`.
#[tokio::test]
async fn operators_chosen_at_run_time_attach_as_trait_objects() {
    let mut doc = TextDoc::new("alice bob");
    let boxed: Box<dyn DynOperator<Text>> = Box::new(Replace::default());
    let arced: Arc<dyn DynOperator<Text>> = Arc::new(Remove);

    let mut entities = vec![
        Entity::fixture("NAME", 0..5),
        Entity::fixture("SECRET", 6..9),
    ];
    Anonymizer::new()
        .with(Rule::label(LabelRef::new("NAME"), boxed))
        .with(Rule::label(LabelRef::new("SECRET"), arced))
        .anonymize(&mut doc, &mut entities, &Scope::default())
        .await
        .unwrap();

    // Both ran: NAME replaced, SECRET erased.
    assert_eq!(doc.text(), "[NAME] ");
}
