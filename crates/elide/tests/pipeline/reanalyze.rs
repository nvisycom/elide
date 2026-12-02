//! The re-run path: `analyze` produces an enrichment artifact (OCR `Layout`)
//! alongside the report; that artifact is persisted and handed to `re_analyze`,
//! which re-recognizes over it *without* re-invoking the enricher. Proven by
//! re-running against an orchestrator whose OCR backend is empty: detection
//! survives only because the seeded artifact carried the OCR text through.

#![cfg(all(feature = "ocr", feature = "mocks"))]

use elide::codec::FormatRegistry;
use elide::enrichment::ocr::MockBackend;
use elide::entity::Entity;
use elide::modality::image::{Image, ImageLocation, LayoutRegion};
use elide::primitive::{BoundingBox, Dimensions, Point};
use elide::redaction::HiddenContentPolicy;
use elide::report::{AnalyzedDocument, Artifacts};
use elide::{ErrorKind, Orchestrator, PartId, Result};

use crate::support::orchestrator::{TestOrchestrator, cover_anonymizer, ocr_analyzer};

/// Any decodable PNG: the mock OCR backend ignores the pixels and returns its
/// canned regions, so the fixture only has to decode to an image.
const SAMPLE: &[u8] = include_bytes!("../testdata/png/plain.png");

/// The fixture document's name, its depth-1 part key in the report.
const DOC: &str = "plain.png";

fn loc() -> ImageLocation {
    ImageLocation::new(BoundingBox::from_origin(
        Point::new(0.0, 0.0),
        Dimensions::new(200.0, 20.0),
    ))
}

/// An orchestrator whose image pipeline enriches with `backend` and detects
/// email addresses in the OCR text. The anonymizer erases what it finds.
fn orchestrator(registry: FormatRegistry, backend: MockBackend) -> Result<Orchestrator> {
    Ok(TestOrchestrator::bare()
        .with_registry(registry)
        .with_image(ocr_analyzer(backend)?, cover_anonymizer())
        .build())
}

fn image_entities(analyzed: &AnalyzedDocument) -> Vec<Entity<Image>> {
    analyzed
        .report
        .parts()
        .get::<Image>(&PartId::root())
        .ok()
        .map(|part| part.entities())
        .map(<[_]>::to_vec)
        .unwrap_or_default()
}

/// `re_analyze` reuses the prior OCR `Layout` instead of re-enriching: the
/// re-run finds the same entity even though its orchestrator's OCR backend is
/// empty, because the seeded artifact, not a fresh OCR call, supplies the text.
#[tokio::test]
async fn re_analyze_reuses_the_prior_ocr_artifact() -> Result<()> {
    // OCR text carrying a detectable email.
    let region = LayoutRegion::new(loc(), "write to alice@example.com today");

    // First pass: a real OCR backend produces the Layout, the pattern
    // recognizer detects the email over it.
    let first = orchestrator(
        FormatRegistry::with_builtin(),
        MockBackend::with(vec![region]),
    )?;
    let mut document = FormatRegistry::with_builtin()
        .decode(SAMPLE, "png", HiddenContentPolicy::default())
        .await?;
    let analyzed = first.analyze(&mut document).await?;

    let found = image_entities(&analyzed);
    assert_eq!(found.len(), 1, "the email is detected in the OCR text");
    assert!(
        analyzed.artifacts.part::<Image>(&PartId::root()).is_some(),
        "analyze surfaces the OCR Layout as the document's part artifact",
    );

    // Second pass: re-run against an orchestrator whose OCR backend is EMPTY.
    // If re_analyze re-enriched, it would OCR nothing and detect nothing; it
    // instead seeds the recognition with the persisted Layout.
    let second = orchestrator(FormatRegistry::with_builtin(), MockBackend::new())?;
    let mut document = FormatRegistry::with_builtin()
        .decode(SAMPLE, "png", HiddenContentPolicy::default())
        .await?;
    let reanalyzed = second
        .re_analyze(&mut document, &analyzed.artifacts)
        .await?;

    let again = image_entities(&reanalyzed);
    assert_eq!(
        again.len(),
        1,
        "re_analyze detects the same email — the seeded Layout was reused, not re-OCR'd",
    );
    assert_eq!(
        again[0].label(),
        found[0].label(),
        "the re-run finds the same label as the first pass",
    );
    Ok(())
}

/// A control: without the seed, an empty OCR backend genuinely finds nothing,
/// so the reuse in the test above is what carries detection, not a stray match.
#[tokio::test]
async fn an_empty_backend_without_a_seed_finds_nothing() -> Result<()> {
    let orchestrator = orchestrator(FormatRegistry::with_builtin(), MockBackend::new())?;
    let mut document = FormatRegistry::with_builtin()
        .decode(SAMPLE, "png", HiddenContentPolicy::default())
        .await?;
    let analyzed = orchestrator.analyze(&mut document).await?;
    assert!(
        image_entities(&analyzed).is_empty(),
        "an empty OCR backend yields no text, so nothing is detected",
    );
    Ok(())
}

/// The persist path: serialize `analyze`'s artifacts, ship them across a review
/// gap, then `Orchestrator::schema` them back and feed the
/// rebuilt set to `re_analyze`, the OCR text survives the wire, so the re-run
/// reuses it against an empty OCR backend rather than re-OCR'ing.
#[tokio::test]
async fn artifacts_round_trip_through_deserialize_for_a_re_run() -> Result<()> {
    let region = LayoutRegion::new(loc(), "write to alice@example.com today");

    // First pass produces the OCR Layout; serialize the artifacts out.
    let first = orchestrator(
        FormatRegistry::with_builtin(),
        MockBackend::with(vec![region]),
    )?;
    let mut document = FormatRegistry::with_builtin()
        .decode(SAMPLE, "png", HiddenContentPolicy::default())
        .await?;
    let analyzed = first.analyze(&mut document).await?;
    assert_eq!(image_entities(&analyzed).len(), 1);
    let json = serde_json::to_string(&analyzed.artifacts).expect("artifacts serialize");
    let digest = analyzed.artifacts.digest();

    // Rebuild the Artifacts from the wire through the orchestrator, then re-run
    // against an EMPTY OCR backend: detection survives only because the restored
    // Layout carried the text through deserialize.
    let second = orchestrator(FormatRegistry::with_builtin(), MockBackend::new())?;
    let mut de = serde_json::Deserializer::from_str(&json);
    let restored: Artifacts = second.schema().read(&digest, &mut de)?;
    let mut document = FormatRegistry::with_builtin()
        .decode(SAMPLE, "png", HiddenContentPolicy::default())
        .await?;
    let reanalyzed = second.re_analyze(&mut document, &restored).await?;

    assert_eq!(
        image_entities(&reanalyzed).len(),
        1,
        "the deserialized Layout was reused — the email survived the wire round trip",
    );
    Ok(())
}

/// A document's artifacts never seed another: the root part of every document
/// shares one path, so a set made from other content is refused rather than
/// read as this one's.
#[tokio::test]
async fn artifacts_from_another_document_are_refused() -> Result<()> {
    let orchestrator = orchestrator(FormatRegistry::with_builtin(), MockBackend::new())?;
    let registry = FormatRegistry::with_builtin();
    let mut first = registry
        .decode("Call Jane.", "txt", HiddenContentPolicy::default())
        .await?;
    let analyzed = orchestrator.analyze(&mut first).await?;
    assert!(analyzed.artifacts.covers(&first));

    let mut other = registry
        .decode("Call John.", "txt", HiddenContentPolicy::default())
        .await?;
    let Err(error) = orchestrator
        .re_analyze(&mut other, &analyzed.artifacts)
        .await
    else {
        panic!("artifacts from another document must be refused");
    };
    assert_eq!(error.kind(), ErrorKind::MalformedInput);
    Ok(())
}
