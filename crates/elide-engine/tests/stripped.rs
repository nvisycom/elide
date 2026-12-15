//! The report records the hidden content decode strips: an embedded file no
//! codec can read is reported before redaction removes it, and the applied
//! report records it afresh even when built by hand.

use bytes::Bytes;
use elide_codec::mocks::{MOCK_EXT, MockPart, encode_mock, mock_format};
use elide_core::Result;
use elide_core::content::{ContentClass, HiddenContentPolicy, StrippedBy};
use elide_engine::report::Report;
use elide_engine::{Orchestrator, PartId};
use elide_format::FormatRegistry;

/// A mock container whose one blob carries a hint no codec is registered for.
fn container() -> Bytes {
    encode_mock(
        "body",
        &[MockPart {
            id: "notes.bin".to_owned(),
            hint: "bin".to_owned(),
            bytes: Bytes::from_static(b"unreadable notes"),
        }],
    )
}

#[tokio::test]
async fn an_unreadable_embedding_is_reported_before_it_is_removed() -> Result<()> {
    let registry = FormatRegistry::new().with_format(mock_format());
    let orchestrator = Orchestrator::new().with_registry(registry.clone());
    let unreadable = PartId::leaf("notes.bin");

    let mut document = registry
        .decode(container(), MOCK_EXT, &HiddenContentPolicy::default())
        .await?;

    let analyzed = orchestrator.analyze(&mut document).await?;
    let reported: Vec<(ContentClass, StrippedBy)> = analyzed
        .report
        .parts()
        .stripped_from(&unreadable)
        .map(|item| (item.class, item.stripped_by))
        .collect();
    assert_eq!(reported, [(ContentClass::Unreadable, StrippedBy::Policy)]);

    // A report built by hand carries no stripped section; applying records it.
    let report = Report::new(document.source());
    let applied = orchestrator.anonymize_with(&mut document, report).await?;
    assert_eq!(applied.parts().stripped_from(&unreadable).count(), 1);
    let out = document.encode()?;
    assert!(
        !out.as_bytes()
            .windows(b"unreadable notes".len())
            .any(|w| w == b"unreadable notes"),
        "the unreadable embedding shipped"
    );
    Ok(())
}
