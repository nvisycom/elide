//! The PDF codec without detection, layer by layer (`pdf-layer`) and whole
//! (`pdf-codec`).
//!
//! Decoding opens the document (`open`), rebuilds it without its hidden content
//! (`rebuild`), surfaces its `images` and `attachments`, and reads its `text`
//! layer, which `parse`s every page's content stream. Encoding deletes the
//! glyphs of each detection (`redact-text`) and removes images
//! (`remove-images`) in a copy of the rebuilt document, saves it (`finish`),
//! and validates what was written (`check`). Each layer is timed alone, from an
//! input prepared outside the measurement; the redactions are every word of six
//! letters or more.
//!
//! The documents are the committed placement corpus (real producers, a page or
//! a few each), a generated many-page document that shows how cost scales, and,
//! when `ELIDE_BENCH_PDF` names one, a real document from outside the
//! repository:
//!
//! ```sh
//! ELIDE_BENCH_PDF=/path/to/document.pdf cargo bench -p elide-pdf --features bench --bench codec
//! ```
//!
//! Throughput is the size of the text layer.

use std::hint::black_box;
use std::path::Path;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use elide_codec::Document;
use elide_codec::content::ContentData;
use elide_core::content::HiddenContentPolicy;
use elide_core::modality::text::{Detected, Text, TextLocation, TextReplacement};
use elide_core::modality::{ChunkReader, DataWriter};
use elide_core::redaction::Redactions;
use elide_pdf::bench;
use elide_pdf::codec::pdf_format;
use lopdf::content::{Content, Operation};
use lopdf::{Document as Lopdf, Object, Stream, dictionary};
use tokio::runtime::{Builder, Runtime};

/// The committed documents, each from another producer.
const CORPUS: [(&str, &[u8]); 3] = [
    (
        "typst-report",
        include_bytes!("../testdata/corpus/typst-report.pdf"),
    ),
    (
        "chrome-letter",
        include_bytes!("../testdata/corpus/chrome-letter.pdf"),
    ),
    (
        "reportlab-invoice",
        include_bytes!("../testdata/corpus/reportlab-invoice.pdf"),
    ),
];

/// The pages of the generated document, and the lines on each.
const GENERATED_PAGES: usize = 100;
const LINES_PER_PAGE: usize = 50;

/// The variable naming a further PDF to bench.
const VARIABLE: &str = "ELIDE_BENCH_PDF";

/// The shortest word redacted, so a page's redactions are words rather than
/// single letters.
const SHORTEST_REDACTED: usize = 6;

fn runtime() -> Runtime {
    Builder::new_current_thread()
        .build()
        .expect("tokio runtime")
}

/// A document of [`GENERATED_PAGES`] pages, each [`LINES_PER_PAGE`] lines of
/// Helvetica, so the cost of a long document is measured on a known shape.
fn generated() -> Vec<u8> {
    let mut doc = Lopdf::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font },
    });
    let kids: Vec<Object> = (0..GENERATED_PAGES)
        .map(|page| {
            let mut operations = vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 10.into()]),
                Operation::new("TL", vec![14.into()]),
                Operation::new("Td", vec![40.into(), 760.into()]),
            ];
            for line in 0..LINES_PER_PAGE {
                let text = format!(
                    "Account {page:03}-{line:02}: Jane Roe, jane.roe@example.com, \
                     +1 (628) 555-0175, card 4111 1111 1111 1111."
                );
                operations.push(Operation::new("Tj", vec![Object::string_literal(text)]));
                operations.push(Operation::new("T*", vec![]));
            }
            operations.push(Operation::new("ET", vec![]));
            let content = Content { operations }.encode().expect("encode content");
            let content = doc.add_object(Stream::new(dictionary! {}, content));
            doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => resources,
                "Contents" => content,
            })
            .into()
        })
        .collect();
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Count" => GENERATED_PAGES as i64,
            "Kids" => kids,
        }
        .into(),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).expect("save the generated document");
    out
}

/// The documents to bench: the corpus, the generated document, and the one
/// `ELIDE_BENCH_PDF` names when set.
fn documents() -> Vec<(String, Vec<u8>)> {
    let mut documents: Vec<_> = CORPUS
        .into_iter()
        .map(|(name, bytes)| (name.to_owned(), bytes.to_vec()))
        .collect();
    documents.push((format!("generated-{GENERATED_PAGES}-pages"), generated()));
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

/// `pdf` decoded for glyph deletion; without the `render` feature no page is
/// rendered.
async fn decode(pdf: &[u8]) -> Document {
    pdf_format()
        .decode(
            ContentData::new(pdf.to_vec().into()),
            &HiddenContentPolicy::default(),
        )
        .await
        .expect("decode pdf")
}

/// Read `document`'s text layer, returning a removal of every word of at least
/// [`SHORTEST_REDACTED`] letters, and the layer's byte length.
fn read(document: &mut Document) -> (Redactions<Text>, u64) {
    let stream = document.stream_mut::<Text>("body").expect("pdf is text");
    let chunks = stream.chunks().expect("read the text layer");
    let mut redactions = Vec::new();
    let mut len = 0;
    for chunk in &chunks {
        let text = chunk.data.as_str();
        len += text.len() as u64;
        let TextLocation::Detected(Detected::Rendered { span, page, rects }) = &chunk.location
        else {
            continue;
        };
        let mut start = None;
        for (at, c) in text.char_indices().chain([(text.len(), ' ')]) {
            match (c.is_alphanumeric(), start) {
                (true, None) => start = Some(at),
                (false, Some(from)) => {
                    if text[from..at].chars().count() >= SHORTEST_REDACTED {
                        let range = span.start + from..span.start + at;
                        redactions.push((
                            TextLocation::rendered(range, *page, rects.clone()),
                            TextReplacement::Removed,
                        ));
                    }
                    start = None;
                }
                _ => {}
            }
        }
    }
    (Redactions::from_iter(redactions), len)
}

/// Each layer alone: the decode layers in the order decoding runs them, then
/// the encode layers on the rebuilt document, each from a prepared input.
fn bench_layers(c: &mut Criterion) {
    for (name, pdf) in documents() {
        let opened = bench::open(&pdf).expect("open");
        let rebuilt = opened.rebuild().expect("rebuild");
        let layer = rebuilt.text().expect("read the text layer");
        let words = layer.words(SHORTEST_REDACTED);
        let images = rebuilt.images().expect("read images");
        let contents = rebuilt.contents();
        let redacted = || {
            let mut edit = rebuilt.edit();
            edit.redact_text(&rebuilt, &layer, &words)
                .expect("redact text");
            edit
        };
        let written = redacted().finish().expect("finish");

        let mut group = c.benchmark_group(format!("pdf-layer/{name}"));
        group.throughput(Throughput::Bytes(layer.len() as u64));
        group.sample_size(10);

        group.bench_function("open", |b| b.iter(|| bench::open(black_box(&pdf))));
        group.bench_function("rebuild", |b| b.iter(|| black_box(&opened).rebuild()));
        group.bench_function("images", |b| b.iter(|| black_box(&rebuilt).images()));
        group.bench_function("attachments", |b| {
            b.iter(|| black_box(&rebuilt).attachments())
        });
        group.bench_function("text", |b| b.iter(|| black_box(&rebuilt).text()));
        group.bench_function("parse", |b| {
            b.iter(|| {
                black_box(&contents)
                    .iter()
                    .map(|content| bench::parse(content).expect("parse"))
                    .sum::<usize>()
            })
        });
        group.bench_function("redact-text", |b| {
            b.iter_batched(
                || rebuilt.edit(),
                |mut edit| {
                    edit.redact_text(&rebuilt, &layer, black_box(&words))
                        .expect("redact text");
                    edit
                },
                BatchSize::PerIteration,
            );
        });
        if !images.is_empty() {
            group.bench_function("remove-images", |b| {
                b.iter_batched(
                    || rebuilt.edit(),
                    |mut edit| {
                        edit.remove_images(black_box(&images))
                            .expect("remove images");
                        edit
                    },
                    BatchSize::PerIteration,
                );
            });
        }
        group.bench_function("finish", |b| {
            b.iter_batched(redacted, |edit| edit.finish(), BatchSize::PerIteration);
        });
        group.bench_function("check", |b| b.iter(|| black_box(&written).check()));

        group.finish();
    }
}

/// The whole codec through its public `Format`: decode, and encode with every
/// long word redacted, for the sum the layers add up to.
fn bench_codec(c: &mut Criterion) {
    let rt = runtime();

    for (name, pdf) in documents() {
        let read_document = || {
            let mut document = rt.block_on(decode(&pdf));
            let (redactions, _) = read(&mut document);
            (document, redactions)
        };
        let (_, len) = read(&mut rt.block_on(decode(&pdf)));

        let mut group = c.benchmark_group(format!("pdf-codec/{name}"));
        group.throughput(Throughput::Bytes(len));
        group.sample_size(10);

        group.bench_function("decode", |b| {
            b.iter(|| rt.block_on(decode(black_box(&pdf))));
        });

        group.bench_function("encode", |b| {
            b.iter_batched(
                read_document,
                |(mut document, redactions)| {
                    rt.block_on(async {
                        let mut stream = document.stream_mut::<Text>("body").expect("pdf is text");
                        stream.write_at(redactions).await.expect("redact");
                    });
                    let encoded = black_box(&document).encode().expect("encode");
                    (document, encoded)
                },
                BatchSize::PerIteration,
            );
        });

        group.finish();
    }
}

criterion_group!(benches, bench_layers, bench_codec);
criterion_main!(benches);
