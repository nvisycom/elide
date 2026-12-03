//! An attachment whose filename names no format: read as the format its
//! declared type names, redacted, and kept.

use elide::Result;
use elide::codec::FormatRegistry;
use elide::codec::mail::eml_format;
use elide::codec::plain::{json_format, txt_format};

use super::readback::decoded_text;
use crate::support::fixture::Fixture;

const FIXTURE: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/eml/unnamed_type.eml"
    ),
    source: include_bytes!("../testdata/eml/unnamed_type.eml"),
    extension: "eml",
};

#[tokio::test]
async fn an_attachment_is_read_as_its_declared_type() -> Result<()> {
    let outcome = FIXTURE.run().await?;
    let raw = outcome.redacted_text();
    assert!(raw.contains("filename=\"export.dat\""), "{raw}");

    let text = decoded_text(&outcome.redacted, "eml").await;
    assert!(!text.contains("dana.reed@example.com"), "{text}");
    assert!(text.contains("\"owner\""), "{text}");
    Ok(())
}

/// The attachment is routed to the JSON codec: without it, no format reads
/// the attachment, which is then removed; with it alone beside the message's
/// own formats, it is kept and redacted.
#[tokio::test]
async fn the_attachment_is_routed_to_the_json_codec() -> Result<()> {
    let without = FormatRegistry::new()
        .with_format(eml_format())
        .with_format(txt_format());
    let raw = FIXTURE.run_with(without).await?.redacted_text();
    assert!(!raw.contains("export.dat"), "{raw}");

    let with = FormatRegistry::new()
        .with_format(eml_format())
        .with_format(txt_format())
        .with_format(json_format());
    let outcome = FIXTURE.run_with(with).await?;
    assert!(outcome.redacted_text().contains("filename=\"export.dat\""));
    let text = decoded_text(&outcome.redacted, "eml").await;
    assert!(!text.contains("dana.reed@example.com"), "{text}");
    Ok(())
}
