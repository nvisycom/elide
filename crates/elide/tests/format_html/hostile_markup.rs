//! Markup a browser reads differently from an XML parser: attributes after a
//! `/`, unquoted values, and script URLs spelled with HTML references are read
//! as a browser reads them, so their handlers are removed and their PII
//! redacted; a construct a browser ends early ends there, and what follows it
//! is sanitized as the markup a browser reads.

use elide::Result;

use crate::support::asserts::{
    assert_content_preserved, assert_pii_removed, assert_tokens_present,
};
use crate::support::fixture::Fixture;

const FIXTURE: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/html/hostile_markup.html"
    ),
    source: include_bytes!("../testdata/html/hostile_markup.html"),
    extension: "html",
};

const EARLY_COMMENT_END: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/html/early_comment_end.html"
    ),
    source: include_bytes!("../testdata/html/early_comment_end.html"),
    extension: "html",
};

#[tokio::test]
async fn html_reads_tags_as_a_browser_does() -> Result<()> {
    let outcome = FIXTURE.run().await?;
    let redacted = outcome.redacted_text();

    assert_pii_removed!(
        redacted,
        "onclick",
        "onmouseover",
        "javascript",
        "steal()",
        "jane.roe@example.com",
        "555-0142",
    );
    // The phone number sat in a `data-*` attribute no reader sees, which the
    // rebuild leaves out rather than redacts.
    assert_tokens_present!(redacted, "[email_address]");
    assert_content_preserved!(
        redacted,
        "<span>the office</span>",
        "<a>Profile</a>",
        r#"<a title="Account">Card</a>"#,
        "<a>Pay</a>",
        r#"<input value="[email_address]" disabled="">"#,
    );
    Ok(())
}

#[tokio::test]
async fn a_comment_a_browser_ends_early_ends_there() -> Result<()> {
    let outcome = EARLY_COMMENT_END.run().await?;
    let redacted = outcome.redacted_text();
    assert_pii_removed!(redacted, "onerror", "steal()");
    assert_content_preserved!(redacted, r#"<p>Hello<img src="x">--&gt;</p>"#);
    Ok(())
}
