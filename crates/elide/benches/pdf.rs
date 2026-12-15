//! PDF pipeline benchmark, one stage at a time: `decode` (parse and lay out the
//! text layer), `analyze` (detect), `anonymize` (redact), and `encode` (rebuild
//! the file). Each stage is timed alone, its input prepared outside the
//! measurement, so a regression points at the stage that caused it.
//!
//! The committed documents are the generated placement corpus in
//! `elide-pdf/testdata/corpus`, born-digital and fictional. A real document
//! stays out of the repository; name one with `ELIDE_BENCH_PDF` to bench it
//! too:
//!
//! ```sh
//! ELIDE_BENCH_PDF=/path/to/document.pdf cargo bench -p elide --features codec-pdf --bench pdf
//! ```
//!
//! Throughput is the size of the text layer, which drives detection; the file
//! size is mostly fonts and images.

use std::hint::black_box;
use std::path::Path;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use elide::Orchestrator;
use elide::codec::{Document, FormatRegistry};
use elide::content::HiddenContentPolicy;
use elide::detection::Analyzer;
use elide::entity::LabelCatalog;
use elide::modality::ChunkReader;
use elide::modality::text::Text;
use elide::recognition::Scope;
use elide::recognition::pattern::PatternRecognizer;
use elide::redaction::operators::Remove;
use elide::redaction::{Anonymizer, Rule};
use elide::report::Report;
use tokio::runtime::{Builder, Runtime};

/// The committed documents: a typst report (embedded CID fonts, justified text)
/// and a Chrome letter (composite TrueType, Type3, spacing).
const CORPUS: [(&str, &[u8]); 2] = [
    (
        "typst-report",
        include_bytes!("../../elide-pdf/testdata/corpus/typst-report.pdf"),
    ),
    (
        "chrome-letter",
        include_bytes!("../../elide-pdf/testdata/corpus/chrome-letter.pdf"),
    ),
];

/// The variable naming a further PDF to bench.
const VARIABLE: &str = "ELIDE_BENCH_PDF";

fn runtime() -> Runtime {
    Builder::new_current_thread()
        .build()
        .expect("tokio runtime")
}

fn build_orchestrator(registry: FormatRegistry) -> Orchestrator {
    let patterns = PatternRecognizer::builder()
        .with_builtin_patterns()
        .with_builtin_dictionaries()
        .build()
        .expect("build recognizer");
    Orchestrator::new()
        .with_registry(registry)
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_modality::<Text>(
            Analyzer::new().with_recognizer(patterns),
            Anonymizer::new().with(Rule::fallback(Remove)),
        )
}

/// The documents to bench: the committed corpus, and the one `ELIDE_BENCH_PDF`
/// names when set.
fn documents() -> Vec<(String, Vec<u8>)> {
    let mut documents: Vec<_> = CORPUS
        .into_iter()
        .map(|(name, bytes)| (name.to_owned(), bytes.to_vec()))
        .collect();
    if let Ok(path) = std::env::var(VARIABLE) {
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let name = Path::new(&path)
            .file_stem()
            .expect("the PDF path names a file")
            .to_string_lossy()
            .into_owned();
        documents.push((name, bytes));
    }
    documents
}

async fn decode(registry: &FormatRegistry, pdf: &[u8]) -> Document {
    registry
        .decode(pdf, "pdf", &HiddenContentPolicy::default())
        .await
        .expect("decode pdf")
}

/// The byte length of `document`'s text layer.
fn text_len(document: &mut Document) -> u64 {
    let stream = document.stream_mut::<Text>("body").expect("pdf is text");
    let chunks = stream.chunks().expect("read text layer");
    chunks
        .iter()
        .map(|chunk| chunk.data.as_str().len() as u64)
        .sum()
}

fn bench_pdf(c: &mut Criterion) {
    let rt = runtime();
    let registry = FormatRegistry::with_builtin();
    let orchestrator = build_orchestrator(registry.clone());

    for (name, pdf) in documents() {
        let mut probe = rt.block_on(decode(&registry, &pdf));
        let mut group = c.benchmark_group(format!("pdf/{name}"));
        group.throughput(Throughput::Bytes(text_len(&mut probe)));
        // A real document takes seconds a stage; ten samples keep a run short.
        group.sample_size(10);

        group.bench_function("decode", |b| {
            b.iter(|| rt.block_on(decode(&registry, black_box(&pdf))));
        });

        group.bench_function("analyze", |b| {
            b.iter_batched(
                || rt.block_on(decode(&registry, &pdf)),
                |mut document| {
                    let analyzed = rt
                        .block_on(orchestrator.analyze(black_box(&mut document)))
                        .expect("analyze");
                    (document, analyzed)
                },
                BatchSize::PerIteration,
            );
        });

        let analyzed = || -> (Document, Report) {
            rt.block_on(async {
                let mut document = decode(&registry, &pdf).await;
                let report = orchestrator
                    .analyze(&mut document)
                    .await
                    .expect("analyze")
                    .report;
                (document, report)
            })
        };

        group.bench_function("anonymize", |b| {
            b.iter_batched(
                analyzed,
                |(mut document, report)| {
                    let applied = rt
                        .block_on(orchestrator.anonymize_with(black_box(&mut document), report))
                        .expect("anonymize");
                    (document, applied)
                },
                BatchSize::PerIteration,
            );
        });

        group.bench_function("encode", |b| {
            b.iter_batched(
                || {
                    let (mut document, report) = analyzed();
                    // Redacting rewrites the document; the record is not needed.
                    let _applied = rt
                        .block_on(orchestrator.anonymize_with(&mut document, report))
                        .expect("anonymize");
                    document
                },
                |document| {
                    let encoded = black_box(&document).encode().expect("encode");
                    (document, encoded)
                },
                BatchSize::PerIteration,
            );
        });

        group.finish();
    }
}

criterion_group!(benches, bench_pdf);
criterion_main!(benches);
