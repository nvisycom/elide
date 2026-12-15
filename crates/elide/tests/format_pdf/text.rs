//! End-to-end born-digital PDF round-trip: decode → analyze → anonymize →
//! encode, entirely on the pure-Rust text path (no PDFium, no OCR).
//!
//! The fixture is a Courier text-layer PDF, so `elide-pdf` extracts its text
//! directly; the shipped patterns find the PII and the anonymizer rewrites it
//! in the re-encoded document.

use std::assert_matches;
use std::num::NonZeroU32;

use elide::Result;
use elide::audit::{AuditKind, Disclosure, Visibility};
use elide::codec::FormatRegistry;
use elide::content::HiddenContentPolicy;
use elide::entity::{LabelCatalog, builtins};
use elide::modality::text::Text;
use elide::modality::{ChunkReader, ModalityLocation};
use elide::recognition::Scope;
use elide::redaction::operators::{Keep, Remove};
use elide::redaction::{Anonymizer, Rule};
use elide_core::assert_label_present;

use crate::support::asserts::assert_pii_removed;
use crate::support::fixture::Fixture;
use crate::support::orchestrator::{TestOrchestrator, default_text_analyzer};

/// Re-decode a redacted PDF through the public registry and reassemble its
/// born-digital text. The re-encoded content stream is FlateDecode-compressed,
/// so the text is only legible through a real decode, not by grepping bytes.
pub(super) async fn extracted_text(pdf: &[u8]) -> Result<String> {
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(pdf, "pdf", &HiddenContentPolicy::default())
        .await?;
    let stream = document.stream_mut::<Text>("body").expect("pdf is text");
    let mut text = String::new();
    for chunk in stream.chunks()? {
        text.push_str(chunk.data.as_str());
    }
    Ok(text)
}

pub(super) const FIXTURE: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/pdf/born_digital_text.pdf"
    ),
    source: include_bytes!("../testdata/pdf/born_digital_text.pdf"),
    extension: "pdf",
};

/// The six PII values the `pdf/born_digital_text.pdf` fixture carries, none of
/// which may survive redaction.
const PII: [&str; 6] = [
    "alice.johnson@example.com",
    "555-0142",
    "4111 1111 1111 1111",
    "GB29 NWBK 6016 1331 9268 19",
    "123-45-6789",
    "192.168.1.42",
];

#[tokio::test]
async fn born_digital_pdf_detects_and_redacts() -> Result<()> {
    let outcome = FIXTURE.run().await?;

    // The born-digital text layer was extracted (not OCR'd), so the shipped
    // patterns find the PII spread the fixture carries.
    assert_label_present!(
        outcome.entities,
        builtins::EMAIL_ADDRESS.to_ref(),
        builtins::PHONE_NUMBER.to_ref(),
        builtins::PAYMENT_CARD.to_ref(),
        builtins::IBAN.to_ref(),
        builtins::GOVERNMENT_ID.to_ref(),
        builtins::IP_ADDRESS.to_ref(),
    );

    // Re-decode the redacted PDF: whichever path ran, none of the original PII
    // survives. PDF redaction removes the text (glyph deletion keeps a
    // selectable layer minus the detected spans; raster flattens to images), so
    // the guarantee asserted here is that the originals are gone, not that a
    // replacement token was inserted.
    let redacted = extracted_text(&outcome.redacted).await?;
    assert_pii_removed!(
        redacted,
        "alice.johnson@example.com",
        "555-0142",
        "4111 1111 1111 1111",
        "GB29 NWBK 6016 1331 9268 19",
        "123-45-6789",
        "192.168.1.42",
    );

    // Also assert the PII is absent from the raw output bytes. On the glyph
    // path the content stream is FlateDecode-compressed, so this is a weaker
    // check than the decoded one above, but it catches any PII that survives
    // uncompressed (annotations, metadata, an unfiltered stream).
    let raw = String::from_utf8_lossy(&outcome.redacted);
    for pii in PII {
        assert!(!raw.contains(pii), "PII survived in raw output: {pii}");
    }

    // The applied report carries the post-redaction audit.
    assert!(
        !outcome.audited.is_empty(),
        "the applied report should surface the redacted entities",
    );
    for entity in outcome.audited.iter().filter(|e| !e.is_suppressed()) {
        let last = entity
            .audit()
            .events()
            .last()
            .expect("an applied entity has at least one event");
        assert_matches!(
            last.kind,
            AuditKind::Redacted(_),
            "the final provenance event of a redacted entity is its redaction, got {:?}",
            last.kind
        );
    }
    Ok(())
}

/// A `Keep` rule leaves its entity's text in the PDF while the rest is removed:
/// keeping writes nothing, so no glyph is deleted for it.
#[tokio::test]
async fn kept_text_stays_in_the_pdf_and_reads_as_disclosed() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_text(
            default_text_analyzer()?,
            Anonymizer::new()
                .with(Rule::label(builtins::EMAIL_ADDRESS.to_ref(), Keep))
                .with(Rule::fallback(Remove)),
        )
        .build();
    let mut document = registry
        .decode(FIXTURE.source, "pdf", &HiddenContentPolicy::default())
        .await?;
    let applied = orchestrator.anonymize(&mut document).await?;

    let redacted = extracted_text(document.encode()?.as_bytes()).await?;
    assert!(
        redacted.contains("alice.johnson@example.com"),
        "the kept email was removed: {redacted}"
    );
    assert!(!redacted.contains("555-0142"), "the phone number survived");

    // The kept email reads as left visible, something else as withheld, and
    // every finding sits on the one page.
    let found: Vec<_> = applied.parts().entities().collect();
    assert!(found.iter().any(|found| {
        found.entity().label() == &builtins::EMAIL_ADDRESS.to_ref()
            && matches!(
                found.entity().visibility(),
                Some(Visibility::Disclosed(Disclosure::Kept(_)))
            )
    }));
    assert!(
        found
            .iter()
            .any(|found| found.entity().visibility().is_some_and(|v| v.is_withheld()))
    );
    for found in &found {
        let entity = applied
            .parts()
            .entity::<Text>(found.entity().id())
            .expect("a text finding");
        assert_eq!(entity.location().page(), NonZeroU32::new(1));
    }
    Ok(())
}
