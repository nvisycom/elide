//! Applying a report fails closed: a report part with entities that cannot be
//! applied is an error, never a part silently left unredacted.

use elide_codec::Document;
use elide_codec::mocks::{MOCK_EXT, encode_mock, mock_format};
use elide_core::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide_core::entity::Entity;
use elide_core::entity::builtins::EMAIL_ADDRESS;
use elide_core::modality::text::{Text, TextLocation};
use elide_core::modality::{Modality, NoArtifact};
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
    Entity::stub_at(EMAIL_ADDRESS.to_ref(), location)
}

/// An orchestrator over the mock format and one mock document.
async fn setup() -> Result<(Orchestrator, Document)> {
    let registry = FormatRegistry::new().with_format(mock_format());
    let document = registry
        .decode(
            encode_mock("body text", &[]),
            MOCK_EXT,
            &HiddenContentPolicy::default(),
        )
        .await?;
    let orchestrator = Orchestrator::new().with_registry(registry);
    Ok((orchestrator, document))
}

#[tokio::test]
async fn a_part_with_no_pipeline_for_its_modality_is_an_error() -> Result<()> {
    let (orchestrator, mut document) = setup().await?;
    let report =
        Report::new(document.source()).insert_part::<Unregistered>(PartId::root(), vec![entity()]);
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
    let report = Report::new(document.source()).insert_part::<Text>(missing, vec![entity()]);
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
    let report = Report::new(document.source())
        .insert_part::<Unregistered>(PartId::root(), Vec::new())
        .insert_part::<Text>(PartId::leaf("missing.txt"), Vec::new());
    let _applied = orchestrator.anonymize_with(&mut document, report).await?;
    Ok(())
}

/// A document's source is its bytes and the policy asked for it: the same
/// bytes under another policy decode to another document, or embed documents
/// decoded otherwise, so a report made under one is refused under the other,
/// even when the policies differ only in what the document's own format
/// cannot keep.
#[tokio::test]
async fn a_report_is_tied_to_the_policy_its_document_was_decoded_under() -> Result<()> {
    let format = mock_format().with_surfaces([ContentKind::Properties]);
    let registry = FormatRegistry::new().with_format(format);
    let bytes = encode_mock("body text", &[]);
    let decode = |policy: HiddenContentPolicy| {
        let registry = registry.clone();
        let bytes = bytes.clone();
        async move { registry.decode(bytes, MOCK_EXT, &policy).await }
    };
    let stripped = decode(HiddenContentPolicy::default()).await?;
    let again = decode(HiddenContentPolicy::default()).await?;
    // The mock keeps no comments, but a document it embeds may.
    let comments = decode(
        HiddenContentPolicy::default().with_kind(ContentKind::Comment, ContentDisposition::Scan),
    )
    .await?;
    let scanned = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Scan,
    );
    let mut kept = decode(scanned).await?;
    assert_eq!(stripped.source(), again.source());
    assert_ne!(stripped.source(), comments.source());
    assert_ne!(stripped.source(), kept.source());

    let report = Report::new(stripped.source());
    let Err(error) = Orchestrator::new().anonymize_with(&mut kept, report).await else {
        panic!("a report made under another policy must be refused");
    };
    assert_eq!(error.kind(), ErrorKind::Mismatch);
    Ok(())
}
