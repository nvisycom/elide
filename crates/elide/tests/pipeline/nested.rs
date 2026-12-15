//! A document's parts, keyed by their path in it: its own content at the root,
//! each container part beneath it, nested parts below those. This exercises the
//! `PartId` path model that keeps every part distinct, and the report's tie to
//! the one document it covers.

#![cfg(all(
    feature = "codec-png",
    feature = "codec-docx",
    feature = "mocks",
    feature = "llm",
    feature = "ocr",
))]

use elide::codec::FormatRegistry;
use elide::content::HiddenContentPolicy;
use elide::enrichment::ocr::MockBackend;
use elide::modality::image::{Image, ImageLocation, LayoutRegion};
use elide::modality::text::Text;
use elide::primitive::{BoundingBox, Dimensions, Point};
use elide::{ErrorKind, PartId, Result};

use crate::support::orchestrator::{
    TestOrchestrator, build_anonymizer, cover_anonymizer, default_text_analyzer, ocr_analyzer,
};

/// A real (small) PNG the image codec decodes.
const SAMPLE_PNG: &[u8] = include_bytes!("../testdata/png/plain.png");

/// An orchestrator that redacts inside images: OCR text carrying a detectable
/// email, a pattern recognizer over it, an erase anonymizer.
fn orchestrator(registry: FormatRegistry) -> Result<elide::Orchestrator> {
    let region = LayoutRegion::new(
        ImageLocation::new(BoundingBox::from_origin(
            Point::new(0.0, 0.0),
            Dimensions::new(200.0, 20.0),
        )),
        "write to alice@example.com today",
    );
    Ok(TestOrchestrator::bare()
        .with_registry(registry)
        .with_image(
            ocr_analyzer(MockBackend::with(vec![region]))?,
            cover_anonymizer(),
        )
        .build())
}

/// An image's own content is the report's root part, and its OCR layout the
/// root's artifact; the report and its applied record cover the image.
#[tokio::test]
async fn a_documents_own_content_is_the_root_part() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = orchestrator(registry.clone())?;
    let mut document = registry
        .decode(SAMPLE_PNG, "png", &HiddenContentPolicy::default())
        .await?;

    let analyzed = orchestrator.analyze(&mut document).await?;
    assert!(analyzed.report.covers(&document));
    assert!(
        analyzed.artifacts.part::<Image>(&PartId::root()).is_some(),
        "the OCR layout was surfaced at the root",
    );

    let source = analyzed.report.source();
    let applied = orchestrator
        .anonymize_with(&mut document, analyzed.report)
        .await?;
    assert_eq!(applied.source(), document.source());
    assert_eq!(applied.source(), source);
    assert!(!document.encode()?.as_bytes().is_empty());
    Ok(())
}

/// A DOCX's own body (its `word/document.xml`) is the root part, so its PII is
/// detected there and redacted, not only its embedded media.
#[tokio::test]
async fn a_documents_own_body_is_redacted() -> Result<()> {
    const SAMPLE_DOCX: &[u8] = include_bytes!("../testdata/docx/body_header_hyperlink.docx");

    let registry = FormatRegistry::with_builtin();
    let orchestrator = TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_text(default_text_analyzer()?, build_anonymizer::<Text>())
        .build();
    let mut document = registry
        .decode(SAMPLE_DOCX, "docx", &HiddenContentPolicy::default())
        .await?;

    let analyzed = orchestrator.analyze(&mut document).await?;
    let entities = analyzed
        .report
        .parts()
        .get::<Text>(&PartId::root())?
        .entities();
    assert!(!entities.is_empty(), "the body's email was detected");

    let _applied = orchestrator
        .anonymize_with(&mut document, analyzed.report)
        .await?;
    let out = document.encode()?;
    let body = elide_office::test_util::read_part(out.as_bytes(), "word/document.xml")
        .expect("output has a word/document.xml part");
    let body = String::from_utf8(body).expect("body is UTF-8");
    assert!(!body.contains("bob.smith@example.com"), "{body}");
    assert!(
        body.contains("[email_address]"),
        "the replacement landed in the body"
    );
    Ok(())
}

/// A nested container whose OWN body carries PII *and* which contains a
/// descendant that also carries PII has BOTH redacted, the container's own
/// redaction is not clobbered by re-decoding the original when its descendants
/// are folded. Regression for the fold-order data-loss bug.
///
/// The fixture `testdata/docx/nested.docx` is three DOCX nested by embedding:
/// `outer.docx` (body `alice@example.com`) → `word/embeddings/middle.docx`
/// (body `bob@example.com`) → `word/embeddings/leaf.docx` (body
/// `carol@example.com`), so each container level has its own body PII at a
/// known depth.
#[tokio::test]
async fn a_nested_container_keeps_its_own_redaction_when_a_descendant_folds() -> Result<()> {
    const NESTED_DOCX: &[u8] = include_bytes!("../testdata/docx/nested.docx");

    let registry = FormatRegistry::with_builtin();
    let orchestrator = TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_text(default_text_analyzer()?, build_anonymizer::<Text>())
        .build();
    let mut document = registry
        .decode(NESTED_DOCX, "docx", &HiddenContentPolicy::default())
        .await?;

    let analyzed = orchestrator.analyze(&mut document).await?;
    // All three bodies are reached: outer (the root), middle (depth 1, a
    // container with its own body), and leaf (depth 2).
    let depths: Vec<usize> = analyzed
        .report
        .parts()
        .ids()
        .map(|(id, _)| id.depth())
        .collect();
    assert!(
        depths.contains(&0) && depths.contains(&1) && depths.contains(&2),
        "every nesting level's body is analyzed; got depths {depths:?}",
    );

    let _applied = orchestrator
        .anonymize_with(&mut document, analyzed.report)
        .await?;

    // Decode the output tree and assert NO body email survives at any level ,
    // in particular middle.docx's own `bob@example.com`, which the fold bug drops.
    let out = document.encode()?;
    let out_bytes = out.as_bytes().to_vec();
    let read = |pkg: &[u8], part: &str| {
        elide_office::test_util::read_part(pkg, part).map(String::from_utf8_lossy_owned)
    };
    let outer_body = read(&out_bytes, "word/document.xml").expect("outer body");
    assert!(
        !outer_body.contains("alice@example.com"),
        "outer body: {outer_body}"
    );

    let middle_bytes =
        elide_office::test_util::read_part(&out_bytes, "word/embeddings/middle.docx")
            .expect("middle embedded");
    let middle_body = read(&middle_bytes, "word/document.xml").expect("middle body");
    assert!(
        !middle_body.contains("bob@example.com"),
        "the nested container's OWN body redaction was lost: {middle_body}",
    );

    let leaf_bytes = elide_office::test_util::read_part(&middle_bytes, "word/embeddings/leaf.docx")
        .expect("leaf embedded in middle");
    let leaf_body = read(&leaf_bytes, "word/document.xml").expect("leaf body");
    assert!(
        !leaf_body.contains("carol@example.com"),
        "leaf body: {leaf_body}"
    );
    Ok(())
}

/// A report applies only to the content it was made from: one made from another
/// document is refused before anything is redacted.
#[tokio::test]
async fn a_report_on_another_document_is_refused() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = orchestrator(registry.clone())?;
    let mut analyzed = registry
        .decode("Call Jane.", "txt", &HiddenContentPolicy::default())
        .await?;
    let report = orchestrator.analyze(&mut analyzed).await?.report;

    let mut other = registry
        .decode("Call John.", "txt", &HiddenContentPolicy::default())
        .await?;
    let Err(error) = orchestrator.anonymize_with(&mut other, report).await else {
        panic!("a report on another document must be refused");
    };
    assert_eq!(error.kind(), ErrorKind::Mismatch);
    assert_eq!(
        other.encode()?.as_bytes(),
        b"Call John.",
        "nothing was redacted"
    );
    Ok(())
}
