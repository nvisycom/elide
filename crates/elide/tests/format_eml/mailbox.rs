//! End-to-end mbox round trip: each message redacted as an EML of its own, and
//! each envelope written neutral.

use elide::Result;

use super::readback::decoded_text;
use crate::support::fixture::Fixture;

const FIXTURE: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/eml/mailbox.mbox"
    ),
    source: include_bytes!("../testdata/eml/mailbox.mbox"),
    extension: "mbox",
};

#[tokio::test]
async fn mbox_redacts_every_message() -> Result<()> {
    let outcome = FIXTURE.run().await?;
    let raw = outcome.redacted_text();
    assert_eq!(raw.matches("From MAILER-DAEMON ").count(), 2, "{raw}");
    assert!(raw.contains("\n>From the desk of Alice.\n"), "{raw}");

    let text = decoded_text(&outcome.redacted, "mbox").await;
    assert!(text.contains("My IP is "), "{text}");
    for value in ["alice.johnson@example.com", "555-0142", "192.168.1.42"] {
        assert!(!text.contains(value), "`{value}` survived:\n{text}");
    }
    Ok(())
}
