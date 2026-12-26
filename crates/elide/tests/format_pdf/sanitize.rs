//! Hidden content through the codec: stripped at decode and checked on encode.

use bytes::Bytes;
use elide::Orchestrator;
use elide::codec::Document;
use elide::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide::detection::Analyzer;
use elide::entity::LabelCatalog;
#[cfg(feature = "operator-datetime")]
use elide::entity::builtins;
#[cfg(feature = "operator-datetime")]
use elide::modality::ChunkReader;
use elide::modality::text::Text;
use elide::recognition::Scope;
#[cfg(feature = "operator-datetime")]
use elide::redaction::Operator;
use elide::redaction::operators::Remove;
#[cfg(feature = "operator-datetime")]
use elide::redaction::operators::{DateGranularity, GeneralizeDate, Replace};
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
    let policy =
        HiddenContentPolicy::default().with_kinds(ContentKind::METADATA, ContentDisposition::Scan);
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

/// A PDF date is surfaced as the ISO 8601 date it names, and takes a new
/// value only as a date a PDF date holds, written back as one; anything else
/// removes the entry.
#[cfg(feature = "operator-datetime")]
#[tokio::test]
async fn a_pdf_date_is_read_in_iso_and_written_back_as_a_pdf_date() {
    let policy =
        HiddenContentPolicy::default().with_kind(ContentKind::Properties, ContentDisposition::Scan);
    let mut doc = decode(test_util::dated(), policy.clone()).await;
    let properties = doc.stream_mut::<Text>("properties").expect("properties");
    let surfaced: Vec<_> = properties
        .chunks()
        .expect("chunks")
        .into_iter()
        .map(|chunk| chunk.data.as_str().to_owned())
        .collect();
    assert_eq!(surfaced, ["2024-01-02T03:04:05+01:00"]);

    let year = dated_redacted(&policy, GeneralizeDate::new(DateGranularity::Year)).await;
    assert!(contains(&year, b"/CreationDate(D:2024)"));
    let label = dated_redacted(&policy, Replace::new("[DATE]")).await;
    assert!(!contains(&label, b"/CreationDate"));
}

/// The dated PDF decoded under `policy`, its date redacted by `operator`, and
/// encoded.
#[cfg(feature = "operator-datetime")]
async fn dated_redacted(
    policy: &HiddenContentPolicy,
    operator: impl Operator<Text> + 'static,
) -> Bytes {
    let mut doc = decode(test_util::dated(), policy.clone()).await;
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_modality::<Text>(
            Analyzer::new(),
            Anonymizer::new().with(Rule::label(builtins::DATE_TIME.to_ref(), operator)),
        );
    let _applied = orchestrator.anonymize(&mut doc).await.expect("anonymize");
    doc.encode().expect("encode").to_bytes()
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
