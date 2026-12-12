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
use crate::primitive::{ComponentId, Confidence, Multiplier};
use crate::redaction::{Attribution, HiddenContentKind, LeakProfile};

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
    "3d6f9307f498b6e8a04208029b9f01f610ca059e5e631ea1421a058647d5a1f4", // flagged
    "3b0b9ed8b4f228585a610d90454cf384877650d8aa48f26ff57ef0f1adcffa30", // fused
    "74fc4afcfa11b685fb3df8339b8a46d6f139e18e1c1fef70a33b4075d21a0a68", // resolved
    "2f51472eff79dd8aa0b2ed5e1d7dd43efce1889326eb5b6ef8ca6be50465a013", // contested
    "ff3bddb1d53a3e643c70317613ec9d243181e90eb8c931e744f86ab759009aa5", // calibrated
    "2ff88dc76627a8e271af22fcf3844cbe9310b126be5e43a5222cd8ceecd76647", // refined
    "fa40c28f9dbed1c789319578f3c336fb9996d30cad4e33a8f2baea78a09f22e4", // selected
    "13d8bf6ba93f5579b62866737002c44a16d1547f03ba3ed26c1c22056b53e936", // redacted
    "6e637590ccf2a0df5a5d5e1ad7702614f7c51254ddb92b48752aa3449309ac42", // included
    "538f75d58efd453cf9c1376b29b73f1f3f23b49a44df7643a6c163105bcb0b66", // relabel
    "6f40365ce983114e825d8661646f5741e555338fd13cade3343b68d4758efccf", // relocate
    "58b7210fcc306e2627c157cbde33d0b1982f94ed35e8e0aee4250fb0eaef456b", // suppress
    "9856bd447d336c565ffcb189a3a5be3592c6c8bb803d099199544c9c66ec81a7", // confirm
    "61fdc43ac546ea4d87ebd350fc82563a228d4a614f63a254ae4253e67a700d55", // annotated
    "10ee7c7578bc95090ef167af6b455262808909eac4ed9d4d270a71dcaaf53ce6", // dropped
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
