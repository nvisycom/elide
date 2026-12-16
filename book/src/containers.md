# Containers

A DOCX holds body text, document properties, and embedded images: parts in two
modalities, text and image, each needing its own analyzer and anonymizer. The
`Orchestrator` drives them: register a pipeline per modality, and it sends
every part to the matching one.

```rust,no_run
use elide::prelude::operators::*;
use elide::prelude::*;
use elide::recognition::llm::LlmRecognizer;
# use elide::recognition::llm::backend::MockBackend;
use elide::recognition::pattern::PatternRecognizer;

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("contract.docx")?;
#   let vision = MockBackend::<Image>::new();

    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(bytes, "docx", &HiddenContentPolicy::default())
        .await?;

    let orchestrator = Orchestrator::new()
        .with_registry(registry)
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_modality::<Text>(
            Analyzer::new()
                .with_recognizer(PatternRecognizer::builder().with_builtin_patterns().build()?),
            Anonymizer::new().with(Rule::fallback(Replace::new("[REDACTED]"))),
        )
        .with_modality::<Image>(
            // A vision model finds faces and signatures.
            Analyzer::new().with_recognizer(LlmRecognizer::with_default(vision)),
            Anonymizer::new()
                .with(Rule::label(builtins::FACE.to_ref(), Blur::new(12.0)?))
                .with(Rule::fallback(Cover::default())),
        );

    let applied = orchestrator.anonymize(&mut document).await?;

    std::fs::write("contract.redacted.docx", document.encode()?.as_bytes())?;
    // The applied report records every finding and what was done with it,
    // and what hidden content was stripped: keep it beside the output, and
    // anchor its digest (which covers the entities) where it cannot be
    // rewritten.
    std::fs::write("contract.report.json", serde_json::to_vec(&applied)?)?;
    println!("report digest: {}", applied.digest());
    Ok(())
}
```

`registry.decode` decodes the file's bytes, in the format its extension names,
into a `Document`, recording its source: the digest of the bytes and the
hidden-content policy they were decoded under. A report on the document
carries its source, so it applies to that document alone: `anonymize_with`
refuses a report made from another, such as another file, this one edited
since, or this one decoded under another policy. `anonymize` analyzes every
part, redacts it, and writes the parts back into the container; `encode` then
produces a complete replacement file. It returns the applied report: every
entity found, each with its trail of decisions, and the redaction applied to
those that were hidden (a suppressed entity, or one a `Keep` rule selects, is
recorded but left as it was). Keep it as the audit of the run; dropping it is
a compiler warning.

Parts in a modality with no pipeline are left untouched, with one exception:
hidden content the policy keeps (a comment, a property) is refused when no
pipeline would analyze it, since it would otherwise pass through unscanned.
The document properties and comments are removed at decode by default (see
[Hidden content](hidden-content.md)); [Properties](metadata.md) shows how to
redact properties field by field instead.

## Many documents

A report covers one document, and what it records travels with that document
alone. To redact several files, run each through `anonymize` (or `analyze` and
`anonymize_with`) and keep one report per file.
