//! End-to-end: a JPEG's EXIF properties are detected and redacted through the
//! real [`Orchestrator`], surfaced as the image's `#exif` text stream of kind
//! `properties`, one segment per field.
//!
//! Under a policy that keeps metadata, the image is the root part and its
//! `#exif` stream a depth-1 part. Every orchestrator detects the labelled
//! fields the scope's catalog declares (or every field, when metadata is
//! flagged) with no configuration, erases them by default, and encodes the
//! image once.

#![cfg(feature = "image")]

use bytes::Bytes;
use elide_core::audit::recognition::{Model, ModelId};
use elide_core::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide_core::entity::{Entity, LabelCatalog, builtins};
use elide_core::modality::text::Text;
use elide_core::primitive::{ComponentId, Confidence};
use elide_core::recognition::{Context, Recognizer, Scope, Subject};
use elide_core::{Component, Result};
use elide_detection::Analyzer;
use elide_engine::Orchestrator;
use elide_format::FormatRegistry;
use elide_image::modality::{Image, ImageLocation};
use elide_image::primitive::{BoundingBox, Dimensions, Point};
use elide_image::test_util::{
    has_gps, is_valid_image, jpeg_with_tags, jpeg_with_thumbnail, pixel, text_tag,
};
use elide_redaction::operators::{Cover, Keep, Remove, Replace};
use elide_redaction::{Anonymizer, Rule};

/// A small JPEG carrying a GPS latitude and an artist.
fn jpeg_with_exif() -> Bytes {
    jpeg_with_tags(true, &[("Artist", "Jane Roe")])
}

/// The artist `jpeg` carries, if any.
fn artist(jpeg: &[u8]) -> Option<String> {
    text_tag(jpeg, "Artist")
}

/// Decode `bytes` with metadata treated as content, run `orchestrator` over it,
/// and return the redacted bytes.
async fn redact(orchestrator: &Orchestrator, bytes: Bytes) -> Bytes {
    redact_under(orchestrator, bytes, ContentDisposition::Scan).await
}

/// Decode `bytes` with metadata as `metadata` says, run `orchestrator`
/// over it, and return the redacted bytes.
async fn redact_under(
    orchestrator: &Orchestrator,
    bytes: Bytes,
    metadata: ContentDisposition,
) -> Bytes {
    let registry = FormatRegistry::with_builtin();
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        metadata,
    );
    let mut document = registry
        .decode(bytes, "jpg", &policy)
        .await
        .expect("decode jpeg");
    let _applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    document.encode().expect("encode").to_bytes()
}

/// An orchestrator over the builtin catalog with nothing configured.
fn orchestrator() -> Orchestrator {
    Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_registry(FormatRegistry::with_builtin())
}

#[tokio::test]
async fn labelled_fields_are_detected_and_erased_with_nothing_configured() {
    let original = jpeg_with_exif();
    assert!(has_gps(&original), "fixture should carry GPS");

    let orchestrator = orchestrator();
    let registry = FormatRegistry::with_builtin();
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Scan,
    );
    let mut document = registry
        .decode(original, "jpg", &policy)
        .await
        .expect("decode jpeg");
    let analyzed = orchestrator.analyze(&mut document).await.expect("analyze");

    // The `#exif` stream was reached: a depth-1 part of kind properties.
    let parts = analyzed.report.parts();
    assert!(
        parts
            .ids()
            .any(|(id, _)| id.depth() == 1 && parts.kind(id) == Some(ContentKind::Properties)),
        "the #exif stream should be analyzed; parts: {:?}",
        parts.ids().collect::<Vec<_>>()
    );

    let _applied = orchestrator
        .anonymize_with(&mut document, analyzed.report)
        .await
        .expect("anonymize");
    let out = document.encode().expect("encode").to_bytes();
    assert!(!has_gps(&out), "GPS survived");
    assert_eq!(artist(&out), None, "artist survived");
    assert!(is_valid_image(&out), "output not a valid image");
}

#[tokio::test]
async fn a_metadata_anonymizer_overwrites_what_it_can() {
    let orchestrator = orchestrator().with_anonymizer::<Text>(
        Anonymizer::new()
            .with(Rule::label(
                builtins::PERSON_NAME.to_ref(),
                Replace::new("[REDACTED]"),
            ))
            .with(Rule::label(
                builtins::GEOLOCATION_METADATA.to_ref(),
                Replace::new("[REDACTED]"),
            )),
    );
    let out = redact(&orchestrator, jpeg_with_exif()).await;
    assert_eq!(artist(&out).as_deref(), Some("[REDACTED]"));
    // A coordinate cannot hold text, so the overwrite removes it.
    assert!(!has_gps(&out), "GPS survived the overwrite");
}

#[tokio::test]
async fn the_catalog_decides_which_fields_are_redacted() {
    let catalog: LabelCatalog = [(*builtins::PERSON_NAME).clone()].into_iter().collect();
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(catalog))
        .with_registry(FormatRegistry::with_builtin());
    let out = redact(&orchestrator, jpeg_with_exif()).await;
    assert_eq!(artist(&out), None, "artist survived");
    assert!(has_gps(&out), "GPS was redacted outside the catalog");
}

#[tokio::test]
async fn flagging_redacts_every_field_without_a_catalog() {
    let orchestrator = Orchestrator::new().with_registry(FormatRegistry::with_builtin());
    let out = redact_under(&orchestrator, jpeg_with_exif(), ContentDisposition::Flag).await;
    assert_eq!(artist(&out), None, "artist survived");
    assert!(!has_gps(&out), "GPS survived");
}

#[tokio::test]
async fn a_metadata_anonymizer_treats_flagged_fields() {
    let orchestrator = Orchestrator::new()
        .with_anonymizer::<Text>(
            Anonymizer::new()
                .with(Rule::label(
                    builtins::PERSON_NAME.to_ref(),
                    Replace::new("[REDACTED]"),
                ))
                .with(Rule::label(builtins::GEOLOCATION_METADATA.to_ref(), Keep)),
        )
        .with_registry(FormatRegistry::with_builtin());
    let out = redact_under(&orchestrator, jpeg_with_exif(), ContentDisposition::Flag).await;
    assert_eq!(artist(&out).as_deref(), Some("[REDACTED]"));
    assert!(has_gps(&out), "GPS was redacted despite a rule keeping it");
}

/// A rule keeping one field of a group loses to another field's erasure: the
/// field goes with its group, and a field outside the group stays.
#[tokio::test]
async fn a_kept_field_goes_with_its_group() {
    let bytes = jpeg_with_tags(
        false,
        &[("Make", "Acme"), ("Model", "X1"), ("Artist", "Jane Roe")],
    );

    let registry = FormatRegistry::with_builtin();
    let orchestrator = Orchestrator::new()
        .with_anonymizer::<Text>(
            Anonymizer::new()
                .with(Rule::<Text>::predicate(
                    |cx| {
                        cx.entity
                            .audit()
                            .flagged()
                            .and_then(|flagged| flagged.segment.as_deref())
                            != Some("Make")
                    },
                    Keep,
                ))
                .with(Rule::fallback(Remove)),
        )
        .with_registry(registry.clone());
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Flag,
    );
    let mut document = registry
        .decode(bytes, "jpg", &policy)
        .await
        .expect("decode jpeg");
    let _applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    let out = document.encode().expect("encode").to_bytes();

    assert_eq!(text_tag(&out, "Make"), None);
    assert_eq!(text_tag(&out, "Model"), None);
    assert_eq!(artist(&out).as_deref(), Some("Jane Roe"));
}

/// A blank overwrite holds nothing, so the field goes and the encode check has
/// nothing to object to.
#[tokio::test]
async fn overwriting_a_field_with_nothing_removes_it() {
    let orchestrator = Orchestrator::new()
        .with_anonymizer::<Text>(Anonymizer::new().with(Rule::label(
            builtins::PERSON_NAME.to_ref(),
            Replace::new(""),
        )))
        .with_registry(FormatRegistry::with_builtin());
    let out = redact_under(&orchestrator, jpeg_with_exif(), ContentDisposition::Flag).await;
    assert_eq!(artist(&out), None);
}

#[tokio::test]
async fn a_flagged_field_no_rule_covers_is_erased() {
    let orchestrator = Orchestrator::new()
        .with_anonymizer::<Text>(Anonymizer::new().with(Rule::label(
            builtins::PERSON_NAME.to_ref(),
            Replace::new("[REDACTED]"),
        )))
        .with_registry(FormatRegistry::with_builtin());
    let out = redact_under(&orchestrator, jpeg_with_exif(), ContentDisposition::Flag).await;
    assert_eq!(artist(&out).as_deref(), Some("[REDACTED]"));
    assert!(!has_gps(&out), "GPS survived with no rule covering it");
}

#[tokio::test]
async fn registering_a_metadata_analyzer_keeps_the_flagged_fields() {
    let orchestrator = orchestrator().with_modality::<Text>(
        Analyzer::new(),
        Anonymizer::new().with(Rule::fallback(Remove)),
    );
    let out = redact(&orchestrator, jpeg_with_exif()).await;
    assert!(!has_gps(&out), "GPS survived");
}

/// An image recognizer that flags the whole frame, so the pixel track redacts
/// and the buffer goes dirty, exercising the both-dirty composition.
#[derive(Debug, Component)]
#[component(name = "whole-frame", version = "1.0.0")]
struct WholeFrame;

impl Recognizer<Image> for WholeFrame {
    async fn recognize(
        &self,
        subject: &Subject<Image>,
        _ctx: &Context<'_>,
    ) -> Result<Vec<Entity<Image>>> {
        let dims = subject.data().dimensions();
        let bbox = BoundingBox::from_origin(
            Point::new(0.0, 0.0),
            Dimensions::new(f64::from(dims.width), f64::from(dims.height)),
        );
        let location = ImageLocation::new(bbox);
        let entity = Entity::new(
            Confidence::MAX,
            Model::new(
                ComponentId::new("whole-frame", "1"),
                builtins::PERSON_NAME.to_ref(),
                location,
                ModelId::new("model"),
            ),
        );
        Ok(vec![entity])
    }
}

/// Both tracks at once: a JPEG whose PIXELS are redacted (image pipeline) AND
/// whose EXIF GPS is erased (the text pipeline over its properties) must compose into one
/// output carrying both edits, through the real analyze + anonymize.
#[tokio::test]
async fn pixel_redaction_and_gps_erasure_compose_end_to_end() {
    let original = jpeg_with_exif();
    let before = pixel(&original, 0, 0).expect("decode fixture");

    let orchestrator = orchestrator().with_modality::<Image>(
        Analyzer::new().with_recognizer(WholeFrame),
        Anonymizer::new().with(Rule::fallback(Cover::default())),
    );
    let out = redact(&orchestrator, original).await;

    // Properties track: GPS is gone.
    assert!(!has_gps(&out), "GPS survived the both-track redaction");
    // Pixel track: the frame was erased (blacked out), so the top-left pixel is
    // no longer the fixture's red.
    let after = pixel(&out, 0, 0).expect("decode output");
    assert_ne!(before, after, "pixels were not redacted");
}

/// A kept thumbnail is image content: with no image pipeline to detect in it
/// or erase it, it would ship as it was, so the run is refused instead.
#[tokio::test]
async fn kept_hidden_content_no_pipeline_claims_is_refused() {
    let registry = FormatRegistry::with_builtin();
    let policy =
        HiddenContentPolicy::default().with_kind(ContentKind::Thumbnail, ContentDisposition::Flag);
    let mut document = registry
        .decode(jpeg_with_thumbnail(), "jpg", &policy)
        .await
        .expect("decode jpeg");
    let error = Orchestrator::new()
        .with_registry(registry.clone())
        .analyze(&mut document)
        .await
        .map(drop)
        .expect_err("no image pipeline");
    assert_eq!(error.kind(), elide_core::ErrorKind::CapabilityUnavailable);

    // With one, the flagged thumbnail is covered.
    let orchestrator = Orchestrator::new()
        .with_registry(registry)
        .with_modality::<Image>(Analyzer::new(), Anonymizer::new());
    let applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    assert!(
        applied.parts().entities().count() > 0,
        "the thumbnail is flagged"
    );
    assert!(is_valid_image(
        &document.encode().expect("encode").to_bytes()
    ));
}
