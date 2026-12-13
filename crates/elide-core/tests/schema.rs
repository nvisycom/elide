//! JSON Schema generation smoke tests for the `schema` feature.
//!
//! Proves the `JsonSchema` derives compile *and* produce a usable schema for
//! the tricky cases: a generic type (`Entity<M>` with its `bound`), fields of
//! external string-like types rendered via `schemars(with = ...)`, and a
//! feature-gated modality type.

#![cfg(feature = "schema")]

use std::num::NonZeroU32;

use elide_core::audit::detection::{Annotated, Calibrated, Contested, Fused, Refined, Resolved};
use elide_core::audit::recognition::{Flagged, Model, Pattern};
use elide_core::audit::redaction::{Redacted, Selected};
use elide_core::audit::review::{Included, Manual};
use elide_core::audit::{AuditEvent, AuditLog};
use elide_core::entity::Entity;
use elide_core::modality::text::{SourceRef, Text, TextLocation};
use elide_core::primitive::UnitBoundingBox;
use elide_core::recognition::Scope;
use schemars::{JsonSchema, schema_for};

/// The 1-based page `number`.
#[cfg(feature = "serde")]
fn page(number: u32) -> NonZeroU32 {
    NonZeroU32::new(number).unwrap()
}

/// The generic `Entity<Text>` generates a schema covering its fields, with the
/// `LanguageTag` field rendered as a string (via `with = "Option<String>"`).
#[test]
fn entity_text_schema() {
    let schema = schema_for!(Entity<Text>);
    let json = serde_json::to_value(&schema).unwrap();
    let text = json.to_string();
    for field in ["id", "label", "location", "confidence", "language", "audit"] {
        assert!(text.contains(field), "schema should mention `{field}`");
    }
}

/// The location schema is a closed set of tagged shapes, not a bag of optional
/// fields: a union (`anyOf`) of `Detected`/`Marked`, each a `oneOf` of
/// `kind`-tagged arms that list their discriminant under `required` and admit
/// no other field, so each JSON value matches exactly one arm. A location
/// naming nothing (`{}`) matches no arm, and a page is numbered from 1. This is
/// the invariant the whole enum redesign exists to express to downstream SDK
/// consumers, so the test asserts the structure (not substrings, which could
/// match a stray description word).
#[test]
fn text_location_schema() {
    let schema = schema_for!(TextLocation);
    let json = serde_json::to_value(&schema).unwrap();

    // Top level is a union of the two sub-schemas.
    let arms = json
        .get("anyOf")
        .or_else(|| json.get("oneOf"))
        .and_then(|v| v.as_array())
        .expect("location schema is a union of Detected/Marked");
    assert_eq!(arms.len(), 2, "two top-level arms (Detected, Marked)");

    // Every leaf variant (resolving $refs into $defs) is a closed object that
    // lists `kind` under `required` — so none of them accepts `{}`, and a mark
    // carrying a span matches only the detected arm.
    let defs = json.get("$defs").and_then(|v| v.as_object());
    let leaf_arms = |node: &serde_json::Value| -> Vec<serde_json::Value> {
        let resolved = node
            .get("$ref")
            .and_then(|r| r.as_str())
            .and_then(|r| r.strip_prefix("#/$defs/"))
            .and_then(|name| defs.and_then(|d| d.get(name)))
            .cloned()
            .unwrap_or_else(|| node.clone());
        resolved
            .get("oneOf")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_else(|| vec![resolved])
    };
    let mut leaves = 0;
    let mut anchor_arrays = 0;
    let mut pages = 0;
    for arm in arms {
        for leaf in leaf_arms(arm) {
            leaves += 1;
            let required = leaf
                .get("required")
                .and_then(|v| v.as_array())
                .expect("each variant lists required fields");
            assert!(
                required.iter().any(|f| f == "kind"),
                "variant arm must require `kind`: {leaf}"
            );
            assert_eq!(
                leaf.get("additionalProperties"),
                Some(&serde_json::Value::Bool(false)),
                "variant arm must admit no other field: {leaf}"
            );
            if let Some(page) = leaf.get("properties").and_then(|p| p.get("page")) {
                pages += 1;
                assert_eq!(
                    page.get("minimum").and_then(|m| m.as_u64()),
                    Some(1),
                    "`page` must be numbered from 1: {leaf}"
                );
            }
            // An anchor array (`refs`/`rects`) must carry `minItems: 1` — the
            // non-empty invariant expressed in the schema, not just at deserialize,
            // so a generated SDK validator rejects an empty anchor too. A rendered
            // detection is the exception: it names its page, and lists no
            // rectangle when the page never draws it.
            let properties = leaf.get("properties");
            let detected = properties.and_then(|p| p.get("span")).is_some();
            for field in ["refs", "rects"] {
                if detected && field == "rects" {
                    continue;
                }
                if let Some(array) = properties.and_then(|p| p.get(field)) {
                    anchor_arrays += 1;
                    assert_eq!(
                        array.get("minItems").and_then(|m| m.as_u64()),
                        Some(1),
                        "`{field}` must require minItems: 1: {leaf}"
                    );
                }
            }
        }
    }
    // Inline, Source, Rendered (detected) + Source, Rendered (marked) = 5.
    assert_eq!(leaves, 5, "five concrete variant shapes");
    // Source on each of Detected and Marked, and the marked Rendered = 3.
    assert_eq!(anchor_arrays, 3, "three non-empty anchor arrays");
    // Rendered on each of Detected and Marked = 2 pages.
    assert_eq!(pages, 2, "two page numbers");
}

/// The authoritative runtime contract behind the schema: the serde impl rejects
/// a location that names nothing and round-trips every real variant. A
/// generated SDK validator mirrors the schema, but this is the behavior the
/// schema describes, tested directly with no extra dependency.
#[cfg(feature = "serde")]
#[test]
fn text_location_rejects_empty_and_round_trips() {
    // A location naming nothing, on page 0, or with a field its shape does not
    // have is unrepresentable on the wire.
    let full = UnitBoundingBox::new(0.0, 0.0, 1.0, 1.0);
    let rect = serde_json::to_string(&full).unwrap();
    for bad in [
        "{}".to_owned(),
        r#"{"kind":"source","span":{"start":0,"end":5},"refs":[]}"#.to_owned(),
        r#"{"kind":"source","refs":[]}"#.to_owned(),
        r#"{"kind":"rendered","page":1,"rects":[]}"#.to_owned(),
        format!(r#"{{"kind":"rendered","page":0,"rects":[{rect}]}}"#),
        format!(r#"{{"kind":"rendered","span":{{"start":0,"end":5}},"page":0,"rects":[{rect}]}}"#),
        format!(r#"{{"kind":"rendered","page":1,"rects":[{rect}],"note":"x"}}"#),
        r#"{"kind":"inline","span":{"start":0,"end":5},"page":1}"#.to_owned(),
    ] {
        assert!(
            serde_json::from_str::<TextLocation>(&bad).is_err(),
            "must reject: {bad}"
        );
    }

    // Every real variant round-trips.
    for good in [
        TextLocation::inline(0..5),
        TextLocation::source(0..5, [SourceRef::new(2..4)]),
        TextLocation::rendered(0..5, page(3), [full]),
        TextLocation::rendered(0..5, page(3), []),
        TextLocation::marked_source(SourceRef::new(3..12)),
        TextLocation::marked_rendered(page(2), full),
    ] {
        let json = serde_json::to_string(&good).expect("serializes");
        let back: TextLocation = serde_json::from_str(&json).expect("round-trips");
        assert_eq!(back, good, "round-trip mismatch for {json}");
    }
}

/// The audit `AuditEvent<M>` (rich enum with external-string and bound cases)
/// generates without panicking.
#[test]
fn event_schema() {
    let _ = schema_for!(AuditEvent<Text>);
}

/// The caller-config `Scope` generates a schema covering its fields.
#[test]
fn scope_schema() {
    let schema = schema_for!(Scope);
    let json = serde_json::to_value(&schema).unwrap();
    let text = json.to_string();
    for field in ["languages", "countries", "labels", "catalog"] {
        assert!(
            text.contains(field),
            "scope schema should mention `{field}`"
        );
    }
}

/// Generic types carry the modality in their schema name, so two modalities'
/// schemas do not collide into `AuditLog` / `AuditLog2` in a combined OpenAPI
/// document. See the `schemars(rename = "{M}...")` on these types. (The
/// cross-modality collision is exercised with a non-core modality in that
/// modality crate's own tests, e.g. `elide-image`.)
#[test]
fn generic_schema_name_carries_modality_prefix() {
    assert_eq!(Entity::<Text>::schema_name(), "TextEntity");
    assert_eq!(AuditLog::<Text>::schema_name(), "TextAuditLog");
}

/// An audit payload's schema is named for the event, as a participle where
/// something happened to the entity, so it does not collide with a caller's own
/// type of a common name (`TextRedaction`, `Selection`, `Calibration`).
#[test]
fn audit_payload_schemas_are_named_for_their_event() {
    let names = [
        Pattern::<Text>::schema_name(),
        Model::<Text>::schema_name(),
        Flagged::<Text>::schema_name(),
        Fused::<Text>::schema_name(),
        Resolved::schema_name(),
        Contested::schema_name(),
        Calibrated::schema_name(),
        Refined::<Text>::schema_name(),
        Redacted::<Text>::schema_name(),
        Selected::schema_name(),
        Included::<Text>::schema_name(),
        Manual::<Text>::schema_name(),
        Annotated::<Text>::schema_name(),
    ];
    assert_eq!(
        names.map(|name| name.into_owned()),
        [
            "TextPattern",
            "TextModel",
            "TextFlagged",
            "TextFused",
            "Resolved",
            "Contested",
            "Calibrated",
            "TextRefined",
            "TextRedacted",
            "Selected",
            "TextIncluded",
            "TextManual",
            "TextAnnotated",
        ]
    );
}
