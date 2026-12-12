//! End-to-end EML round trip: decode → analyze → anonymize → encode.
//!
//! The header fields a reader shows, the HTML body, a text attachment, and a
//! forwarded message are each redacted by their own format; the plain-text
//! alternative, the transport trace, the identifiers, the signature, and an
//! attachment no format reads are taken out.

use elide::Result;
use elide::entity::builtins;
use elide_core::assert_label_present;

use super::readback::decoded_text;
use crate::support::fixture::Fixture;

const FIXTURE: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/eml/support_thread.eml"
    ),
    source: include_bytes!("../testdata/eml/support_thread.eml"),
    extension: "eml",
};

/// Every value the fixture carries that must not survive.
const PII: [&str; 6] = [
    "alice.johnson@example.com",
    "555-0142",
    "4111 1111 1111 1111",
    "GB29 NWBK 6016 1331 9268 19",
    "192.168.1.42",
    "123-45-6789",
];

#[tokio::test]
async fn eml_detects_and_redacts_headers_bodies_and_attachments() -> Result<()> {
    let outcome = FIXTURE.run().await?;
    assert_label_present!(
        outcome.entities,
        builtins::EMAIL_ADDRESS.to_ref(),
        builtins::PHONE_NUMBER.to_ref(),
    );

    let text = decoded_text(&outcome.redacted, "eml").await;
    for value in PII {
        assert!(!text.contains(value), "`{value}` survived:\n{text}");
    }
    // What a reader sees stays: the HTML body's structure and the rest of
    // its text, and the text attachment.
    assert!(text.contains("<p>Best,<br>Support</p>"), "{text}");
    assert!(text.contains("Customer notes"), "{text}");
    Ok(())
}

#[tokio::test]
async fn eml_strips_what_a_reader_never_sees() -> Result<()> {
    let outcome = FIXTURE.run().await?;
    let raw = outcome.redacted_text();
    for gone in [
        "Received:",
        "DKIM-Signature:",
        "Message-ID:",
        "X-Mailer:",
        "Hi team, Alice called",
        "blob.bin",
    ] {
        assert!(!raw.contains(gone), "`{gone}` survived:\n{raw}");
    }
    // A redacted address stays an address a reader accepts.
    assert!(raw.contains("@redacted.invalid>"), "{raw}");
    assert!(raw.contains("Content-Type: multipart/alternative"), "{raw}");
    Ok(())
}
