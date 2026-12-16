//! Hidden content through the codec: stripped at decode and checked on encode.

use bytes::Bytes;
use elide::Orchestrator;
use elide::codec::Document;
use elide::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide::detection::Analyzer;
use elide::entity::LabelCatalog;
use elide::modality::text::Text;
use elide::recognition::Scope;
use elide::redaction::operators::Remove;
use elide::redaction::{Anonymizer, Rule};
use elide_pdf::test_util;

use super::decode;

/// The attachment blob a document surfaces, as `(bytes, hint)`.
fn attachment(doc: &Document) -> Option<(Bytes, String)> {
    doc.blobs()
        .iter()
        .find(|blob| blob.id.as_str().starts_with("att-"))
        .map(|blob| (blob.content.to_bytes(), blob.hint.clone()))
}

/// Whether `haystack` contains `needle`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn decode_removes_metadata_and_surfaces_attachments() {
    let doc = decode(
        test_util::metadata_and_attachment(),
        HiddenContentPolicy::default(),
    )
    .await;
    assert!(doc.changed_at_decode());
    assert_eq!(
        attachment(&doc),
        Some((Bytes::from_static(b"Jane Roe"), "txt".to_owned()))
    );
    let out = doc.encode().expect("encode");
    assert!(!contains(out.as_bytes(), b"/Author"), "Info survived");
}

/// Scanned, the document information is kept as a properties text stream: it
/// ships as it was when nothing redacts it, and a field whose label the catalog
/// declares is redacted away.
#[tokio::test]
async fn scanned_metadata_is_redacted_in_place() {
    let source = test_util::metadata_and_attachment();
    assert!(
        contains(&source, b"(Jane Roe)"),
        "fixture should name the author"
    );
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Scan,
    );
    let kept = decode(source.clone(), policy.clone()).await;
    let out = kept.encode().expect("encode");
    assert!(contains(out.as_bytes(), b"(Jane Roe)"), "Info was dropped");

    let mut doc = decode(source, policy).await;
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_modality::<Text>(
            Analyzer::new(),
            Anonymizer::new().with(Rule::fallback(Remove)),
        );
    let _applied = orchestrator.anonymize(&mut doc).await.expect("anonymize");
    let out = doc.encode().expect("encode");
    assert!(!contains(out.as_bytes(), b"/Author"), "author survived");
    assert!(
        !contains(out.as_bytes(), b"Jane Roe"),
        "the author's name survived"
    );
}

#[tokio::test]
async fn a_removed_attachment_is_dropped_on_encode() {
    let mut doc = decode(
        test_util::metadata_and_attachment(),
        HiddenContentPolicy::default(),
    )
    .await;
    let id = doc
        .blobs()
        .iter()
        .find(|blob| blob.id.as_str().starts_with("att-"))
        .map(|blob| blob.id.clone())
        .expect("attachment blob");
    doc.remove_blob(&id).unwrap();
    let out = doc.encode().expect("encode");
    assert!(
        test_util::attachments(out.as_bytes()).is_empty(),
        "attachment survived"
    );
}
