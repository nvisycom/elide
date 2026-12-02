# elide-engine

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

Drives detection and redaction across whole documents, part by part.

## Overview

A real document is rarely one modality: a DOCX carries text and embedded
images, and a PDF wraps objects of several kinds. A decoded codec document is a
list of parts, each a stream (content a pipeline reads and redacts in place) or
a blob (the bytes of an embedded document). The codec decodes and re-encodes
them, but it has no recognizers, so it cannot detect or redact. This crate
closes the loop.

The `Orchestrator` holds a format registry and one analyze and anonymize
pipeline per modality. It offers each stream to the pipelines until one matches
its modality, decodes each blob into a document of its own and walks it the
same way, then folds the redacted bytes back up the tree. The caller never
names a modality. A run-wide `Scope` (languages, jurisdictions, labels,
catalog) is set once and shared by every pipeline, and a part whose modality
has no pipeline passes through untouched.

Detection and redaction are two phases, so the findings can be reviewed in
between: suppress a false positive, confirm a finding, include a missed one,
relabel or relocate an entity, each recorded on the entity's audit trail.

The `Orchestrator` and the documents it runs over sit at the crate root. What
it produces lives in modules: `report` (what an analysis detected and what
applying it redacted), `review` (a reviewer's edits and the policy that
accepts them), `certificate` (what an applied report withheld, and why), and
`schema` (reading a report, an applied report, a review, or artifacts back
from their serialized form).

```rust
# use elide_core::audit::recognition::{Pattern, PatternRule};
# use elide_core::entity::builtins::EMAIL_ADDRESS;
# use elide_core::entity::Entity;
# use elide_core::modality::text::{Text, TextLocation};
# use elide_core::primitive::Confidence;
# use elide_core::recognition::{Context, Recognizer, Subject};
# use elide_core::Component;
#
# /// Stands in for a real recognizer: finds one fixed address.
# #[derive(Component)]
# struct EmailFinder;
#
# impl Recognizer<Text> for EmailFinder {
#     async fn recognize(
#         &self,
#         subject: &Subject<Text>,
#         _ctx: &Context<'_>,
#     ) -> elide_core::Result<Vec<Entity<Text>>> {
#         let text = subject.data().as_str();
#         Ok(text.find("jane@example.com").map(|start| {
#             let location = TextLocation::inline(start..start + 16);
#             let found = Pattern::new(self.id(), EMAIL_ADDRESS.to_ref(), location, PatternRule::default());
#             Entity::new(Confidence::MAX, found)
#         }).into_iter().collect())
#     }
# }
#
# #[tokio::main(flavor = "current_thread")]
# async fn main() -> elide_core::Result<()> {
use elide_core::entity::LabelCatalog;
use elide_core::modality::text::Text;
use elide_core::recognition::Scope;
use elide_core::redaction::HiddenContentPolicy;
use elide_detection::Analyzer;
use elide_engine::{Orchestrator, PartId, RegistryDocumentExt};
use elide_format::FormatRegistry;
use elide_redaction::operators::Remove;
use elide_redaction::{Anonymizer, Rule};

let registry = FormatRegistry::with_builtin();
let orchestrator = Orchestrator::new()
    .with_registry(registry.clone())
    .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
    .with_modality::<Text>(
        Analyzer::new().with_recognizer(EmailFinder),
        Anonymizer::new().with(Rule::fallback(Remove)),
    );

let text = "Write to jane@example.com";
let mut document = registry
    .document("notes.txt", text, HiddenContentPolicy::default())
    .await?;

// Detect, review the findings, then apply them.
let analyzed = orchestrator.analyze(&mut document).await?;
let part = analyzed.report.parts().get::<Text>(&PartId::root())?;
assert_eq!(part.entities().len(), 1);
let applied = orchestrator.anonymize_with(&mut document, analyzed.report).await?;
// The applied report records how each entity was hidden.
assert!(applied.parts().get::<Text>(&PartId::root())?.entities()[0].is_redacted());

let redacted = document.document.encode()?;
assert!(!String::from_utf8_lossy(redacted.as_bytes()).contains("jane@"));
# Ok(())
# }
```

## The two views

Analysis produces two parallel structures, both keyed by each part's path in
the document (empty for the document's own content, then each container part's
local id), but carrying opposite things:

- The **report** is *references*: each entity is a location into its part plus
  its audit trail, and nothing more. It carries no live document state, so it
  serializes on its own: a review tool can ship it elsewhere, edit it, and
  rebuild it to apply later. Applying it re-decodes each part from the
  document, so a rebuilt report redacts exactly as a freshly analyzed one does.
- The **artifacts** are *content*: the enrichment each entity was found in (an
  image's OCR layout, an audio clip's transcript), kept out of the report so it
  stays references only. Persisted across a review gap, the artifacts let a
  later pass re-recognize (running one more recognizer, say) without invoking
  the OCR or speech-to-text models again.

The modality set is open: a downstream crate can define its own modality and
register it. How the two views store several modalities behind one type is an
internal detail; callers work through typed, modality-generic accessors.

## Documentation

See [`docs/`](../../docs/) for architecture, security, and API documentation.

## Changelog

See [CHANGELOG.md](../../CHANGELOG.md) for release notes and version history.

## License

Apache 2.0 License, see [LICENSE](../../LICENSE)

## Support

- **Documentation**: [docs.nvisy.com](https://docs.nvisy.com)
- **Issues**: [GitHub Issues](https://github.com/nvisycom/elide/issues)
- **Email**: [hello@nvisy.com](mailto:hello@nvisy.com)
