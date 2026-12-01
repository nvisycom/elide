use jiff::Timestamp;
use uuid::Uuid;

use super::detection::{Annotated, Calibrated, Contested, Dropped, Fused, Refined, Resolved};
use super::recognition::{Flagged, Model, ModelId, Pattern, PatternRule};
use super::redaction::{Redacted, RuleMatch, Selected};
use super::review::{Included, Manual, ManualIntent};
use super::*;
use crate::entity::{Entity, EntityCoRef, LabelRef};
use crate::modality::Hint;
use crate::modality::text::{Text, TextLocation};
use crate::primitive::{ComponentId, Confidence};
use crate::redaction::{Attribution, HiddenContentKind, LeakProfile};

/// `event` stamped at the Unix epoch, so its hash is reproducible.
fn fixed(mut event: AuditEvent<Text>) -> AuditEvent<Text> {
    event.timestamp = Timestamp::UNIX_EPOCH;
    event
}

/// One event of every kind, each with every optional field set, chained in
/// a single trail.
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
                HiddenContentKind::Collaboration,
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
            Calibrated::new(ComponentId::new("calibration", "1"), 0.5),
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
/// hash, or to a discriminant it folds in, changes these digests and must be
/// a deliberate format change.
#[test]
fn every_kind_hashes_to_its_pinned_digest() {
    let log = every_kind();
    assert!(log.verify().is_ok());
    let digests: Vec<String> = log.events().iter().map(|e| e.hash().to_string()).collect();
    assert_eq!(digests, PINNED);
}

/// The digests of [`every_kind`]'s events, in order.
const PINNED: [&str; 17] = [
    "5364bbbf2978490c02cbc6e2523062b80ed647f8dc2da68c1eee3bb10653d199", // pattern
    "8a8a420e0372c5d17979a9980dc13833f90a59fb753fff1b73e105540450106e", // model
    "361b00d6edfdcd059aba830596bfe5664eb5b12b27332c0f7c693f798af6c7cb", // flagged
    "a8b947729254a5c549c9822c6f2afb7b82ae59d4d73f05eef58e5b20f5220325", // fused
    "4fce5993d05b0bfc7fed2467d0939b9217908ceacacc56ecb11ea999979f5f48", // resolved
    "b4113bebb3017512ed3d1c54c4b9acb84579146562b8231c1bad2da343a319ec", // contested
    "c329b980514479ea43c950bfaf9ea77bf6de78b66328f48390e01ad424b29e65", // calibrated
    "b592be88fecbacc023d89af9ee79c622dd40859156af0bb2c6e6686e150e9db1", // refined
    "bdf46e52a6464a89da992b840da73b135d1265e7e8e074d8450f41bd2ed4702f", // selected
    "35d407b62edadfbb4a5bdd79ab9964a0a71bfc4624f83a629ef83db23e01af20", // redacted
    "c1487343e94a33987e6392023691a3713d5e4f40540d14d7771c1f8528a7955d", // included
    "a252245c2c1eea7e36c7c2672e95e492d95348e7c3cc7a97fdd419057ac4bdbc", // relabel
    "383cd6e676465b3a15063c165856a6dc8a1ff997d3310f0b3177a1c15fb291de", // relocate
    "4f2eca9e7e825a2e06818fe6711991aa63349636a83d242f6f142af7a9427d0c", // suppress
    "49eed6aba9e2a41590ea9e3db8487b7e5afbeb011d9aacddb0f47bb3224497d1", // confirm
    "ffc730400d3ca72de1861987f3a79bfb376804f8853ba4baa44128172b2a4cce", // annotated
    "f4aa9dd68bc2589ce8abafbd2177581087440624b2ae2d51f85d328420aabf8a", // dropped
];

/// Every event names who acted, typed to what can act there: a component
/// for a recognition, a reconciliation, a drop, or a pick, a reviewer for
/// an inclusion or a decision, and no one for an annotation or for a
/// redaction, whose operator is its selection's.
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

/// An intact trail reads back as written; one altered in transit, or with
/// an event cut from its middle, does not read back at all.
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

/// A redaction must name an earlier selection event: one naming any other
/// event fails verification, even with every hash intact.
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

/// A redaction can leak less than its selection promised (a fallback's
/// safer side ran), never more.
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
