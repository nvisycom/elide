use jiff::Timestamp;
use uuid::Uuid;

use super::detection::{Annotated, Calibrated, Contested, Dropped, Fused, Refined, Resolved};
use super::recognition::{Flagged, Model, ModelId, Pattern, PatternRule};
use super::redaction::{Redacted, RuleMatch, Selected};
use super::review::{Included, Manual, ManualIntent};
use super::*;
use crate::content::ContentClass;
use crate::entity::{Entity, EntityCoRef, LabelRef};
use crate::modality::Hint;
use crate::modality::text::{Text, TextLocation};
use crate::primitive::{ComponentId, Confidence, Multiplier};
use crate::redaction::{Attribution, LeakProfile};

/// `event` stamped at the Unix epoch, so its hash is reproducible.
fn fixed(mut event: AuditEvent<Text>) -> AuditEvent<Text> {
    event.timestamp = Timestamp::UNIX_EPOCH;
    event
}

/// One event of every kind, each with every optional field set, chained in a
/// single trail.
fn every_kind() -> AuditLog<Text> {
    let at = TextLocation::inline(3..9);
    let conf = Confidence::new(0.5).unwrap();
    let operator = ComponentId::new("mask", "1");
    let rival = Entity::<Text>::with_id(
        Uuid::from_u128(7),
        conf,
        Pattern::new(
            ComponentId::new("t", "1"),
            "iban",
            at.clone(),
            PatternRule::default(),
        ),
    );
    let why = Attribution::cited("GDPR", "Art. 17").with_rationale("erasure");
    let events = [
        AuditEvent::new(
            conf,
            Pattern::new(
                ComponentId::new("t", "1"),
                "ssn",
                at.clone(),
                PatternRule {
                    name: "ssn".into(),
                    regex: Some(r"\d{3}".into()),
                    validator: Some("luhn".into()),
                },
            )
            .with_recognized_range(3..9),
        ),
        AuditEvent::new(
            conf,
            Model::new(
                ComponentId::new("t", "1"),
                "ssn",
                at.clone(),
                ModelId {
                    name: "ner".into(),
                    version: Some("2".into()),
                },
            )
            .with_recognized_range(3..9),
        ),
        AuditEvent::new(
            conf,
            Flagged::new(
                ComponentId::new("t", "1"),
                "author",
                at.clone(),
                ContentClass::Comment,
            ),
        ),
        AuditEvent::new(conf, Fused::new(ComponentId::new("union", "1"), at.clone())),
        AuditEvent::new(
            conf,
            Resolved::new(&rival, ComponentId::new("longest", "1")),
        ),
        AuditEvent::new(
            conf,
            Contested::new(&rival, ComponentId::new("review", "1")),
        ),
        AuditEvent::new(
            conf,
            Calibrated::new(
                ComponentId::new("calibration", "1"),
                Multiplier::new(0.5).unwrap(),
            ),
        ),
        AuditEvent::new(
            conf,
            Refined::new(ComponentId::new("context", "1"), "ssn")
                .with_hint(Hint::new(TextLocation::inline(0..2)))
                .with_location(TextLocation::inline(0..2)),
        ),
        AuditEvent::new(
            conf,
            Selected::new(
                operator.clone(),
                LeakProfile::Partial,
                RuleMatch::Tag("pii".into()),
            )
            .with_attribution(why.clone()),
        ),
    ];
    let mut log = AuditLog::default();
    for event in events {
        log.record(fixed(event));
    }
    let selection = log.selection_event().unwrap().hash();
    log.record(fixed(AuditEvent::new(
        conf,
        Redacted::new(selection, LeakProfile::Partial, at.clone()),
    )));
    log.record(fixed(AuditEvent::new(
        conf,
        Included::new("reviewer", "ssn", at.clone()).because(why.clone()),
    )));
    let decisions = [
        ManualIntent::Relabel {
            label: LabelRef::new("iban"),
        },
        ManualIntent::Relocate,
        ManualIntent::Suppress,
        ManualIntent::Confirm,
    ];
    for intent in decisions {
        log.record(fixed(AuditEvent::new(
            conf,
            Manual::new("reviewer", intent, at.clone()).with_attribution(why.clone()),
        )));
    }
    log.record(fixed(AuditEvent::new(
        conf,
        Annotated::new()
            .with_location(TextLocation::inline(13..19))
            .with_recognized_range(3..9)
            .with_language("en".parse().unwrap())
            .with_coref(EntityCoRef::new("c1")),
    )));
    log.record(fixed(AuditEvent::new(
        conf,
        Dropped::superseded(ComponentId::new("structural", "1"), Uuid::from_u128(7)),
    )));
    log
}

/// Pins every kind's hash layout: a change to what an event folds into its
/// hash, or to a discriminant it folds in, changes these digests and must be a
/// deliberate format change.
#[test]
fn every_kind_hashes_to_its_pinned_digest() {
    let log = every_kind();
    assert!(log.verify().is_ok());
    let digests: Vec<String> = log.events().iter().map(|e| e.hash().to_string()).collect();
    assert_eq!(digests, PINNED);
}

/// The digests of [`every_kind`]'s events, in order.
const PINNED: [&str; 17] = [
    "54e8c45612c659383381683a845b616c13ee3f23453a2651d4a7177200b7755f", // pattern
    "5f969c5ff1b8fe7b06d8554d81d936db45fbba46d29e156f876a644ddda03511", // model
    "89127d751975c6224f19fb81d2d075fb758d2871f6cc4c66a2d70fdc6aa328fc", // flagged
    "6d69e463758ee47a4c7cb2d0e38d778ad0107d75dc25b93b5dcf411976ed61d6", // fused
    "c0bae2046a9f83bf6576acde73998033af4ed5321a17caa4d6e0a5ccbccd991d", // resolved
    "dcb97eafe3a4df48e1a0c7a68d1be8732d945eccc18b4da390fceba2bb23224a", // contested
    "e7e060f051b9f7e359cab3e26a9fb037522e3a7159d0ffdb33343cd864a2091e", // calibrated
    "6ebc9356fc7e2ec06d5b20499e24de194befce8adc5abda40faa46a532bd8fbe", // refined
    "a6fed3a20502f03cbaa396a9f11bf41d9f6526edbefad0ad2033e3a73dd71df3", // selected
    "e8192a6e250aa281d60891a6cf1dbe2d45a1b30992449df5cb22b3528c04c94f", // redacted
    "dc5ae4e63ef3a4d9f51f1b1c10e7c423b9915c3d678ea2b9cf95a7ffd86cad33", // included
    "c61663b7133a9799adf0997afdca93d9b1d50baf4fd8a9d696a09d1b222799c4", // relabel
    "daca351691fd46da9057f376c19f31ede884c869c2899ee48d43bc5a13b5a461", // relocate
    "33a6b4def8f678ade7c4ea0372f0b34d102c45ff6f1a8b2974f0232bf55c566b", // suppress
    "5a78ae5f9f7cf392260ac4aa97beb96ba7ac83aee5c519bb756b3a934efc4cf0", // confirm
    "31f019bf1fdc012979f35971b4e18e8fec41f07f4b608f828e4038d356fb6cbe", // annotated
    "438a74fa0df513b2c8bb6c30d9c62b65b00d3f240d213c3817fac08b07e0f961", // dropped
];

/// Every event names who acted, typed to what can act there: a component for a
/// recognition, a reconciliation, a drop, or a pick, a reviewer for an
/// inclusion or a decision, and no one for an annotation or for a redaction,
/// whose operator is its selection's.
#[test]
fn every_kind_names_its_actor() {
    let log = every_kind();
    let actors: Vec<_> = log
        .events()
        .iter()
        .map(|event| match event.actor() {
            Some(Actor::Component(id)) => format!("component {}", id.name),
            Some(Actor::Reviewer(by)) => format!("reviewer {by}"),
            None => "none".to_owned(),
        })
        .collect();
    assert_eq!(
        actors,
        [
            "component t",
            "component t",
            "component t",
            "component union",
            "component longest",
            "component review",
            "component calibration",
            "component context",
            "component mask",
            "none",
            "reviewer reviewer",
            "reviewer reviewer",
            "reviewer reviewer",
            "reviewer reviewer",
            "reviewer reviewer",
            "none",
            "component structural",
        ]
    );
}

/// Editing any recorded payload field breaks verification.
#[test]
fn editing_a_payload_field_breaks_verification() {
    let mut log = every_kind();
    let AuditKind::Selected(selection) = &mut log.events[8].kind else {
        panic!("the ninth event is the selection");
    };
    selection.leak_profile = LeakProfile::Irrecoverable;
    assert!(log.verify().is_err());
}

/// An intact trail reads back as written; one altered in transit, or with an
/// event cut from its middle, does not read back at all.
#[cfg(feature = "serde")]
#[test]
fn a_trail_deserializes_only_once_it_verifies() {
    let log = every_kind();
    let json = serde_json::to_value(&log).unwrap();
    let read: AuditLog<Text> = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(read.events().len(), log.events().len());

    let mut altered = json.clone();
    altered[0]["confidence"] = serde_json::json!(0.99);
    assert!(serde_json::from_value::<AuditLog<Text>>(altered).is_err());

    let mut cut = json;
    cut.as_array_mut().unwrap().remove(0);
    assert!(serde_json::from_value::<AuditLog<Text>>(cut).is_err());
}

/// A selection recorded after a redaction changes the plan, not what the
/// redaction applied.
#[test]
fn a_later_pick_does_not_change_the_applied_selection() {
    let mut log = every_kind();
    let applied = log.applied_selection().cloned().unwrap();
    let conf = Confidence::new(0.5).unwrap();
    let replan = Selected::new(
        ComponentId::new("remove", "1"),
        LeakProfile::Irrecoverable,
        RuleMatch::Fallback,
    );
    log.record(AuditEvent::new(conf, replan.clone()));

    assert_eq!(log.selection(), Some(&replan));
    assert_eq!(log.applied_selection(), Some(&applied));
    assert!(log.verify().is_ok());
}

/// A redaction must name an earlier selection event: one naming any other event
/// fails verification, even with every hash intact.
#[test]
fn a_redaction_naming_no_selection_breaks_verification() {
    let conf = Confidence::new(0.5).unwrap();
    let at = TextLocation::inline(0..2);
    let mut log = AuditLog::<Text>::default();
    log.record(AuditEvent::new(
        conf,
        Pattern::new(
            ComponentId::new("t", "1"),
            "ssn",
            at.clone(),
            PatternRule::default(),
        ),
    ));
    let detection = log.events()[0].hash();
    log.record(AuditEvent::new(
        conf,
        Redacted::new(detection, LeakProfile::Irrecoverable, at),
    ));

    assert!(log.applied_selection().is_none());
    assert!(log.verify().is_err());
}

/// A redaction can leak less than its selection promised (a fallback's safer
/// side ran), never more.
#[test]
fn a_redaction_leakier_than_its_selection_breaks_verification() {
    let conf = Confidence::new(0.5).unwrap();
    let at = TextLocation::inline(0..2);
    let trail = |promised: LeakProfile, applied: LeakProfile| {
        let mut log = AuditLog::<Text>::default();
        log.record(AuditEvent::new(
            conf,
            Pattern::new(
                ComponentId::new("t", "1"),
                "ssn",
                at.clone(),
                PatternRule::default(),
            ),
        ));
        log.record(AuditEvent::new(
            conf,
            Selected::new(
                ComponentId::new("clamp-or-else-keep", "1"),
                promised,
                RuleMatch::Fallback,
            ),
        ));
        let selection = log.selection_event().unwrap().hash();
        log.record(AuditEvent::new(
            conf,
            Redacted::new(selection, applied, at.clone()),
        ));
        log
    };

    assert!(
        trail(LeakProfile::Exposed, LeakProfile::Partial)
            .verify()
            .is_ok()
    );
    assert!(
        trail(LeakProfile::Partial, LeakProfile::Exposed)
            .verify()
            .is_err()
    );
}
