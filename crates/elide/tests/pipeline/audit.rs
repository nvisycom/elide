//! Each entity carries its own tamper-evident audit trail (an [`AuditLog`]),
//! reachable through the facade and verifiable with no `serde` feature.

use std::assert_matches;

use elide::entity::audit::{
    AuditEvent, AuditKind, AuditLog, Pattern, PatternRule, Redacted, RuleMatch, Selected,
};
use elide::entity::{Birth, Entity, LabelRef};
use elide::modality::text::{Text, TextLocation};
use elide::primitive::{ComponentId, Confidence};
use elide::redaction::LeakProfile;

/// A text entity found by a pattern, picked for erasure, then redacted, so its
/// trail has three linked events.
fn redacted_entity(label: &str) -> Entity<Text> {
    let location = TextLocation::inline(0..5);
    let conf = Confidence::new(0.9).unwrap();
    let selection = Selected::new(
        ComponentId::new("remove", "1.0.0"),
        LeakProfile::Irrecoverable,
        RuleMatch::Fallback,
    );
    let mut entity = Entity::new(Birth::new(
        conf,
        Pattern::new(
            ComponentId::new("t", "1"),
            LabelRef::new(label),
            location,
            PatternRule::default(),
        ),
    ));
    entity.record(AuditEvent::new(conf, selection));
    let picked = entity.audit().selection_event().unwrap().hash();
    entity.record(AuditEvent::new(
        conf,
        Redacted::new(
            picked,
            LeakProfile::Irrecoverable,
            TextLocation::inline(0..5),
        ),
    ));
    entity
}

#[test]
fn entity_audit_trail_is_reachable_and_verifies() {
    let entity = redacted_entity("EMAIL_ADDRESS");

    // The trail records every event, linked, and verifies.
    let events = entity.audit().events();
    assert_eq!(events.len(), 3);
    assert_matches!(events[0].kind, AuditKind::Pattern(_));
    assert_matches!(events[1].kind, AuditKind::Selected(_));
    assert_matches!(events[2].kind, AuditKind::Redacted(_));
    // The redaction follows the pick (its single parent) and names it.
    assert_eq!(events[2].parents(), [events[1].hash()]);
    assert_eq!(
        entity.audit().redaction().map(|r| r.selection),
        Some(events[1].hash())
    );
    assert_eq!(
        entity
            .audit()
            .applied_selection()
            .map(|s| s.operator.name.as_str()),
        Some("remove")
    );
    assert!(entity.audit().verify().is_ok());
}

/// Tamper-evidence over the *stored* form: serialize the trail, edit the JSON,
/// and read it back. The recomputed hash no longer matches, so the trail does
/// not deserialize.
#[cfg(feature = "serde")]
#[test]
fn tampering_with_the_serialized_trail_breaks_verification() {
    let entity = redacted_entity("EMAIL_ADDRESS");
    let mut value = serde_json::to_value(entity.audit()).unwrap();

    // Rewrite the detected label's confidence in the stored trail, leaving its
    // stored hash intact.
    value[0]["confidence"] = serde_json::json!(0.1);
    assert!(serde_json::from_value::<AuditLog<Text>>(value).is_err());
}

/// Appending a validly-chained event past the trail's end is caught on read:
/// the trail must have a single tip, and a second self-consistent tail node
/// leaves two sinks.
#[cfg(feature = "serde")]
#[test]
fn appending_a_valid_tail_event_breaks_verification() {
    let entity = redacted_entity("EMAIL_ADDRESS");
    let value = serde_json::to_value(entity.audit()).unwrap();
    let events = value.as_array().unwrap();

    // Re-append the (self-consistent) last event: it still chains from a real
    // parent and its own hash checks out, so a per-event check passes, but now
    // two events are sinks.
    let mut forged = events.clone();
    forged.push(events.last().unwrap().clone());
    assert!(serde_json::from_value::<AuditLog<Text>>(serde_json::json!(forged)).is_err());
}

/// Splicing a self-consistent birth (parentless) event from *another* trail
/// into the middle is caught on read: its hash is referenced by nothing here, so it is
/// an extra sink.
#[cfg(feature = "serde")]
#[test]
fn inserting_an_orphan_event_breaks_verification() {
    let victim = serde_json::to_value(redacted_entity("EMAIL_ADDRESS").audit()).unwrap();
    // A different entity's birth event: distinct hash, parentless, valid on its
    // own, but unrelated to the victim trail.
    let foreign = serde_json::to_value(redacted_entity("PHONE_NUMBER").audit()).unwrap();
    let foreign_birth = foreign.as_array().unwrap()[0].clone();

    let mut forged = victim.as_array().unwrap().clone();
    forged.insert(1, foreign_birth);
    assert!(serde_json::from_value::<AuditLog<Text>>(serde_json::json!(forged)).is_err());
}
