//! A reviewer's mark on a DOCX, named by raw bytes in a part's XML with no
//! decoded span, is redacted like a detection. The bytes are those of the part
//! as given, the upload the reviewer holds, not the copy decode sanitized.

use elide::codec::FormatRegistry;
use elide::content::HiddenContentPolicy;
use elide::entity::builtins;
use elide::modality::text::{SourceRef, Text, TextLocation};
use elide::{Orchestrator, PartId, Result};

use super::{BODY_PART, FIXTURE};
use crate::support::orchestrator::{TestOrchestrator, build_anonymizer, default_text_analyzer};
use crate::support::review::included;

const EMAIL: &str = "bob.smith@example.com";

/// The body part's XML in `docx`.
fn body_xml(docx: &[u8]) -> String {
    let part = elide_office::test_util::read_part(docx, BODY_PART).expect("body part present");
    String::from_utf8(part).expect("body XML is UTF-8")
}

/// A reference to the first `needle` in the body part as given.
fn given(needle: &str) -> SourceRef {
    let at = body_xml(FIXTURE.source)
        .find(needle)
        .expect("the needle is in the body");
    SourceRef::in_part(at..at + needle.len(), BODY_PART)
}

fn orchestrator(registry: &FormatRegistry) -> Result<Orchestrator> {
    Ok(TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_text(default_text_analyzer()?, build_anonymizer::<Text>())
        .build())
}

#[tokio::test]
async fn a_mark_on_the_part_as_given_is_redacted() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = orchestrator(&registry)?;
    let mut document = registry
        .decode(FIXTURE.source, "docx", &HiddenContentPolicy::default())
        .await?;
    let mark = TextLocation::marked_source(given(EMAIL));
    let report = included(&document, builtins::EMAIL_ADDRESS.to_ref(), mark);
    let applied = orchestrator.anonymize_with(&mut document, report).await?;

    let body = body_xml(document.encode()?.as_bytes());
    assert!(!body.contains(EMAIL), "the marked email survived");
    let entities = applied.parts().get::<Text>(&PartId::root())?.entities();
    assert!(entities[0].is_redacted());
    Ok(())
}

/// An editing identifier is stripped on decode, so a mark on it names nothing
/// that ships, and the apply is refused rather than the mark skipped.
#[tokio::test]
async fn a_mark_on_bytes_the_sanitizing_removed_is_refused() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = orchestrator(&registry)?;
    let mut document = registry
        .decode(FIXTURE.source, "docx", &HiddenContentPolicy::default())
        .await?;
    let mark = TextLocation::marked_source(given(r#" w:rsidR="15B54588""#));
    let report = included(&document, builtins::EMAIL_ADDRESS.to_ref(), mark);
    assert!(
        orchestrator
            .anonymize_with(&mut document, report)
            .await
            .is_err()
    );
    Ok(())
}
