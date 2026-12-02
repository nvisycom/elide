//! Applying a report fails closed: a report part with entities that cannot be
//! applied is an error, never a part silently left unredacted.

use elide_codec::content::ContentData;
use elide_codec::mocks::{MOCK_EXT, MockLoader, encode_mock, mock_format};
use elide_codec::{Document, DocumentLoader};
use elide_core::audit::AuditHash;
use elide_core::entity::Entity;
use elide_core::entity::builtins::EMAIL_ADDRESS;
use elide_core::modality::metadata::Metadata;
use elide_core::modality::text::{Text, TextLocation};
use elide_core::modality::{Modality, NoArtifact};
use elide_core::redaction::{Disposition, HiddenContentPolicy};
use elide_core::{ErrorKind, Result};
use elide_engine::report::Report;
use elide_engine::{Orchestrator, PartId};
use elide_format::FormatRegistry;

/// A modality no orchestrator registers, sharing text's types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unregistered;

impl Modality for Unregistered {
    type Artifact = NoArtifact;
    type Data = <Text as Modality>::Data;
    type Location = <Text as Modality>::Location;
    type Replacement = <Text as Modality>::Replacement;

    const NAME: &'static str = "unregistered";
}

/// An entity of modality `M` over the first four bytes.
fn entity<M: Modality<Location = TextLocation>>() -> Entity<M> {
    let location = TextLocation::inline(0..4);
    Entity::fixture_at(EMAIL_ADDRESS.to_ref(), location)
}

/// An orchestrator over the mock format and one mock document.
async fn setup() -> Result<(Orchestrator, Document)> {
    let registry = FormatRegistry::new().with_format(mock_format());
    let document = registry
        .decode(
            encode_mock("body text", &[]),
            MOCK_EXT,
            HiddenContentPolicy::default(),
        )
        .await?;
    let orchestrator = Orchestrator::new().with_registry(registry);
    Ok((orchestrator, document))
}

/// The source digest of `document`, which a hand-built report on it carries.
fn source(document: &Document) -> AuditHash {
    document.source().expect("decoded through a format")
}

#[tokio::test]
async fn a_part_with_no_pipeline_for_its_modality_is_an_error() -> Result<()> {
    let (orchestrator, mut document) = setup().await?;
    let report =
        Report::new(source(&document)).insert_part::<Unregistered>(PartId::root(), vec![entity()]);
    let Err(error) = orchestrator.anonymize_with(&mut document, report).await else {
        panic!("a part no pipeline can apply must fail");
    };
    assert_eq!(error.kind(), ErrorKind::MalformedInput);
    Ok(())
}

#[tokio::test]
async fn a_part_the_documents_do_not_have_is_an_error() -> Result<()> {
    let (orchestrator, mut document) = setup().await?;
    let missing = PartId::leaf("missing.txt");
    let report = Report::new(source(&document)).insert_part::<Text>(missing, vec![entity()]);
    let Err(error) = orchestrator.anonymize_with(&mut document, report).await else {
        panic!("a part the walk never reaches must fail");
    };
    assert_eq!(error.kind(), ErrorKind::MalformedInput);
    Ok(())
}

#[tokio::test]
async fn an_empty_part_that_cannot_be_applied_loses_nothing() -> Result<()> {
    let (orchestrator, mut document) = setup().await?;
    // No pipeline, no such part, and a registered modality the stream is not:
    // none has an entity to apply, so none is an error.
    let report = Report::new(source(&document))
        .insert_part::<Unregistered>(PartId::root(), Vec::new())
        .insert_part::<Text>(PartId::leaf("missing.txt"), Vec::new());
    let _applied = orchestrator.anonymize_with(&mut document, report).await?;
    let report = Report::new(source(&document)).insert_part::<Metadata>(PartId::root(), Vec::new());
    let _applied = orchestrator.anonymize_with(&mut document, report).await?;
    Ok(())
}

/// A document not decoded through a format has no source digest, so no report
/// can be tied to it: analyzing one is refused.
#[tokio::test]
async fn a_document_not_decoded_through_a_format_is_refused() -> Result<()> {
    let content = ContentData::new(encode_mock("body text", &[]));
    let mut document = MockLoader
        .decode(content, HiddenContentPolicy::default())
        .await?;
    assert_eq!(document.source(), None);
    let Err(error) = Orchestrator::new().analyze(&mut document).await else {
        panic!("a document without a source must be refused");
    };
    assert_eq!(error.kind(), ErrorKind::MalformedInput);
    Ok(())
}

/// A document's source is its bytes and the policy it was decoded under: the
/// same bytes under another policy decode to another document, whose text can
/// differ, so a report made under one is refused under the other.
#[tokio::test]
async fn a_report_is_tied_to_the_policy_its_document_was_decoded_under() -> Result<()> {
    let registry = FormatRegistry::new().with_format(mock_format());
    let bytes = encode_mock("body text", &[]);
    let decode = |policy| registry.decode(bytes.clone(), MOCK_EXT, policy);
    let stripped = decode(HiddenContentPolicy::default()).await?;
    let again = decode(HiddenContentPolicy::default()).await?;
    let scanned = HiddenContentPolicy::default().with_metadata(Disposition::ScanAsContent);
    let mut kept = decode(scanned).await?;
    assert_eq!(stripped.source(), again.source());
    assert_ne!(stripped.source(), kept.source());

    let report = Report::new(source(&stripped));
    let Err(error) = Orchestrator::new().anonymize_with(&mut kept, report).await else {
        panic!("a report made under another policy must be refused");
    };
    assert_eq!(error.kind(), ErrorKind::MalformedInput);
    Ok(())
}
