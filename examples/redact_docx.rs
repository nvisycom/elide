//! End-to-end example: detect and redact PII in a DOCX *container*.
//!
//! Where the plain-text example ([`redact_txt`]) drives a single text
//! document, a `.docx` is a *container of parts across modalities*: body
//! text in `word/document.xml` plus embedded images in `word/media/*`. This
//! example wires the [`Orchestrator`], which drives each document and every
//! container part through the right per-modality pipeline:
//!
//! 1. [`FormatRegistry`] decodes the `.docx` into a codec `Document`, which
//!    records the source (bytes and policy) a report on it is tied to.
//! 2. An [`Orchestrator`] is assembled with a text pipeline for the body
//!    text and an image pipeline for the embedded media (mock LLM backend,
//!    so the example runs offline; swap in a real backend to detect in
//!    images).
//! 3. [`analyze`] detects across the document *and* each part, returning an
//!    editable [`Report`] that keeps every part's entities separated. We
//!    print what was found, grouped by part, then [`anonymize_with`] redacts
//!    everything and re-zips the package.
//! 4. We write the redacted `.docx` back out: a complete, drop-in
//!    replacement package, only the redacted parts changed.
//!
//! Run with: `cargo run -p elide-examples --bin redact_docx`.
//!
//! [`redact_txt`]: ./redact_txt.rs
//! [`Orchestrator`]: elide::Orchestrator
//! [`Report`]: elide::report::Report
//! [`analyze`]: elide::Orchestrator::analyze
//! [`anonymize_with`]: elide::Orchestrator::anonymize_with

use elide::prelude::operators::*;
use elide::prelude::*;
use elide::recognition::llm::LlmRecognizer;
use elide::recognition::llm::backend::MockBackend;
use elide::recognition::ner::NerRecognizer;
use elide::recognition::ner::backend::{MockBackend as MockNerBackend, NerBackendExt};
use elide::recognition::pattern::PatternRecognizer;

/// A real `.docx` package baked into the binary so the example is
/// self-contained: body text plus one embedded image.
const SAMPLE: &[u8] = include_bytes!("data/contact.docx");

#[tokio::main]
async fn main() -> Result<()> {
    // 1. Decode the container through the codec layer. The orchestrator
    //    discovers each part's modality by trial, so no modality is named here.
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(SAMPLE, "docx", HiddenContentPolicy::default())
        .await?;

    // 2. Assemble the orchestrator: one shared scope, plus a text pipeline
    //    for the body and an image pipeline for the embedded media. The
    //    scope is modality-free, so it is set once for every pipeline.
    let en = LanguageTag::parse("en")?;
    let orchestrator = Orchestrator::new()
        .with_registry(registry)
        .with_scope(
            Scope::new()
                .with_language(en)
                .with_catalog(LabelCatalog::with_builtins()),
        )
        .with_modality::<Text>(build_text_analyzer()?, build_text_anonymizer())
        .with_modality::<Image>(build_image_analyzer()?, build_image_anonymizer()?);

    // 3. Detect across the body and every container part. The report keeps
    //    each part's findings separate so you can inspect (and edit) them
    //    before anything is redacted.
    let analyzed = orchestrator.analyze(&mut document).await?;
    print_report(&analyzed.report);

    // 4. Apply the (here unedited) report: redact the body, redact each
    //    part, write the parts back, and re-encode the package. The enrichment
    //    (`analyzed.artifacts`) is not needed to redact; it is what a re-run
    //    would reuse. The applied report is the record of what was redacted:
    //    keep it, and anchor its digest where whoever carries it cannot write.
    //    The digest covers the entities and their trails, not the record of
    //    stripped hidden content.
    let applied = orchestrator
        .anonymize_with(&mut document, analyzed.report)
        .await?;
    println!("\napplied report digest: {}", applied.digest());
    let encoded = document.encode()?;

    // 5. Write the redacted `.docx` out. That is the whole deliverable: a
    //    drop-in replacement package the caller saves or forwards.
    let out_path = concat!(env!("CARGO_MANIFEST_DIR"), "/data/contact.redacted.docx");
    std::fs::write(out_path, encoded.as_bytes()).expect("write redacted docx");
    println!(
        "\nwrote redacted {} bytes -> {out_path}",
        encoded.as_bytes().len()
    );

    // 6. Keep the applied report beside it: every entity's trail and the
    //    hidden content stripped. Reading it back with
    //    `Report::deserializer()` verifies each trail.
    let report_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/contact.redacted.report.json"
    );
    let report = serde_json::to_vec_pretty(&applied).expect("serialize the applied report");
    std::fs::write(report_path, report).expect("write the applied report");
    println!("wrote the applied report -> {report_path}");

    Ok(())
}

/// Print the detected entities grouped by where they live: each part by its
/// id, one per line. The document's own content (its body text) is the depth-1
/// part keyed by the document's name; its embedded media are the deeper parts.
/// This is the detect → *inspect* → apply seam the orchestrator exposes via the
/// [`Report`].
fn print_report(report: &Report) {
    println!("--- detected ---");

    // Each part's id, then its entities read back by whichever typed accessor
    // matches its modality (text content vs. an embedded image).
    let mut any_part = false;
    let parts = report.parts();
    for (id, _) in parts.ids() {
        any_part = true;
        let n = parts
            .get::<Text>(id)
            .map(|part| part.entities().len())
            .or_else(|_| parts.get::<Image>(id).map(|part| part.entities().len()))
            .unwrap_or(0);
        println!("part {id}: {n} entities");
    }
    if !any_part {
        println!("parts: none with a matching pipeline");
    }
}

/// Build the body-text analyzer: the real built-in pattern recognizer
/// (with context boosting) plus mock NER and LLM recognizers, behind the
/// standard dedup pipeline.
fn build_text_analyzer() -> Result<Analyzer<Text>> {
    // Real built-in patterns + dictionaries, with context boosting.
    let patterns = PatternRecognizer::builder()
        .with_builtin_patterns()
        .with_builtin_dictionaries()
        .build()?;

    // Mock NER: wired like a real model, limited to the labels it supports;
    // returns no entities offline.
    let backend = MockNerBackend::new()
        .label_scoped([builtins::PERSON_NAME.to_ref(), builtins::ADDRESS.to_ref()]);
    let ner = NerRecognizer::new(backend).with_name("ner-mock");

    // Mock LLM: wired like a real model, returns no entities offline.
    let llm = LlmRecognizer::<MockBackend<Text>>::mock().with_name("llm-mock");

    Ok(Analyzer::new()
        .with_recognizer(patterns)
        .with_recognizer(ner)
        .with_recognizer(llm)
        .with_layer(FuseLayer::max())
        .with_layer(ReconcileLayer::structural())
        .with_layer(ThresholdLayer::default()))
}

/// Build the body anonymizer: an operator per label, plus a fallback.
fn build_text_anonymizer() -> Anonymizer<Text> {
    Anonymizer::new()
        .with(Rule::label(
            builtins::EMAIL_ADDRESS.to_ref(),
            Replace::new("[EMAIL]"),
        ))
        .with(Rule::label(
            builtins::PHONE_NUMBER.to_ref(),
            Replace::new("[PHONE]"),
        ))
        .with(Rule::label(builtins::IBAN.to_ref(), Replace::new("[IBAN]")))
        .with(Rule::label(
            builtins::GOVERNMENT_ID.to_ref(),
            Replace::new("[GOVERNMENT_ID]"),
        ))
        .with(Rule::label(
            builtins::IP_ADDRESS.to_ref(),
            Replace::new("[IP]"),
        ))
        // Keep the last four digits of a card visible, mask the rest.
        .with(Rule::label(
            builtins::PAYMENT_CARD.to_ref(),
            Mask::stars().with_keep_suffix(4),
        ))
        .with(Rule::fallback(Remove))
}

/// Build the image analyzer backed by the mock LLM. It detects nothing
/// offline, but proves the multi-modal container path runs end to end;
/// swap in a real backend to redact inside embedded images.
fn build_image_analyzer() -> Result<Analyzer<Image>> {
    let recognizer = LlmRecognizer::<MockBackend<Image>>::mock().with_name("image-mock");
    Ok(Analyzer::new().with_recognizer(recognizer))
}

/// Build the image anonymizer: blur a detected face, and black out a
/// signature and anything else visual. Inert offline (the mock backend
/// detects nothing), but it wires the image redaction operators the real
/// backend would drive.
fn build_image_anonymizer() -> Result<Anonymizer<Image>> {
    Ok(Anonymizer::new()
        .with(Rule::label(builtins::FACE.to_ref(), Blur::new(12.0)?))
        .with(Rule::fallback(Cover::default())))
}
