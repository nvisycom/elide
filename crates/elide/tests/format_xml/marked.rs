//! A reviewer's mark on XML, named by bytes of the document as given, is
//! redacted like a detection, though the rebuild stripped what came before it.

use elide::codec::FormatRegistry;
use elide::content::HiddenContentPolicy;
use elide::entity::builtins;
use elide::modality::text::{SourceRef, Text, TextLocation};
use elide::{Orchestrator, PartId, Result};

use crate::support::bytes::{contains, find};
use crate::support::orchestrator::{TestOrchestrator, build_anonymizer, default_text_analyzer};
use crate::support::review::included;

const SOURCE: &[u8] = b"<?xml version=\"1.0\"?><contact><?track id=\"42\"?>\
<email>taro.yamada@example.com</email></contact>";
const EMAIL: &[u8] = b"taro.yamada@example.com";

/// A reference to the first `needle` in the document as given.
fn given(needle: &[u8]) -> SourceRef {
    let at = find(SOURCE, needle).expect("the needle is in the document");
    SourceRef::new(at..at + needle.len())
}

fn orchestrator(registry: &FormatRegistry) -> Result<Orchestrator> {
    Ok(TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_text(default_text_analyzer()?, build_anonymizer::<Text>())
        .build())
}

#[tokio::test]
async fn a_mark_on_the_document_as_given_is_redacted() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(SOURCE, "xml", &HiddenContentPolicy::default())
        .await?;
    let mark = TextLocation::marked_source(given(EMAIL));
    let report = included(&document, builtins::EMAIL_ADDRESS.to_ref(), mark);
    let applied = orchestrator(&registry)?
        .anonymize_with(&mut document, report)
        .await?;
    let entities = applied.parts().get::<Text>(&PartId::root())?.entities();
    assert!(entities[0].is_redacted());
    let out = document.encode()?;
    assert!(
        !contains(out.as_bytes(), EMAIL),
        "the marked email survived"
    );
    Ok(())
}

/// The processing instruction is stripped on decode, so a mark on it names
/// nothing that ships, and the apply is refused rather than the mark skipped.
#[tokio::test]
async fn a_mark_on_bytes_the_rebuild_removed_is_refused() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(SOURCE, "xml", &HiddenContentPolicy::default())
        .await?;
    let mark = TextLocation::marked_source(given(br#"id="42""#));
    let report = included(&document, builtins::EMAIL_ADDRESS.to_ref(), mark);
    let applied = orchestrator(&registry)?
        .anonymize_with(&mut document, report)
        .await;
    assert!(applied.is_err());
    Ok(())
}
