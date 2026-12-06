//! A real PDF from outside the repository through the whole pipeline: decode →
//! analyze → anonymize → encode → decode again.
//!
//! Real documents are third-party, so they stay out of the repository: the
//! test reads the one `ELIDE_E2E_PDF` names, and is `#[ignore]`d so it runs
//! only when asked for with one named.
//! The report and the redacted PDF are written to the gitignored
//! `testdata/pdf/audits/` and `testdata/pdf/results/`, under the document's
//! file name, for inspection.
//!
//! ```sh
//! ELIDE_E2E_PDF=/path/to/document.pdf make test-pdf-e2e
//! ```

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::Path;

use elide::Result;
use elide::codec::FormatRegistry;
use elide::modality::ChunkReader;
use elide::modality::text::{Detected, Text, TextLocation};
use elide::redaction::HiddenContentPolicy;

use crate::support::fixture::Fixture;

/// The variable naming the PDF to run.
const VARIABLE: &str = "ELIDE_E2E_PDF";

/// The shortest redacted value whose survival on its page is checked: a
/// shorter one (a two-digit day, an initial) occurs in unrelated words too
/// often to tell a leak from a coincidence.
const SHORTEST_CHECKED: usize = 4;

/// The characters beyond its own a redaction may take from its page's text:
/// the spaces read from the gaps on either side of the deleted glyphs.
const GAP_SLACK: usize = 2;

/// The fixture for the document `ELIDE_E2E_PDF` names. Its path sits in
/// `testdata/pdf/` so the artifacts land beside the repository's own PDFs.
fn fixture() -> Fixture {
    let source =
        std::env::var(VARIABLE).unwrap_or_else(|_| panic!("set {VARIABLE} to the PDF to run"));
    let bytes = std::fs::read(&source).unwrap_or_else(|e| panic!("read {source}: {e}"));
    let name = Path::new(&source)
        .file_name()
        .expect("the PDF path names a file")
        .to_string_lossy();
    let path = format!("{}/tests/testdata/pdf/{name}", env!("CARGO_MANIFEST_DIR"));
    Fixture {
        path: Box::leak(path.into_boxed_str()),
        source: Box::leak(bytes.into_boxed_slice()),
        extension: "pdf",
    }
}

/// The text of each page of `pdf`, by page number.
async fn pages(pdf: &[u8]) -> Result<BTreeMap<NonZeroU32, String>> {
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(pdf, "pdf", HiddenContentPolicy::default())
        .await?;
    let stream = document.stream_mut::<Text>("body").expect("pdf is text");
    let mut pages = BTreeMap::<NonZeroU32, String>::new();
    for chunk in stream.chunks()? {
        let page = page_of(&chunk.location).expect("a pdf chunk is on a page");
        pages.entry(page).or_default().push_str(chunk.data.as_str());
    }
    Ok(pages)
}

/// The page `location` is on, when it is on one.
fn page_of(location: &TextLocation) -> Option<NonZeroU32> {
    match location {
        TextLocation::Detected(Detected::Rendered { page, .. }) => Some(*page),
        _ => None,
    }
}

#[tokio::test]
#[ignore = "reads the PDF ELIDE_E2E_PDF names"]
async fn an_external_pdf_is_redacted_end_to_end() -> Result<()> {
    let fixture = fixture();
    let original = pages(fixture.source).await?;
    let outcome = fixture.run().await?;
    let redacted = pages(&outcome.redacted).await?;

    let mut labels = BTreeMap::<String, (usize, usize)>::new();
    for entity in &outcome.audited {
        let (found, removed) = labels.entry(entity.label().to_string()).or_default();
        *found += 1;
        *removed += usize::from(entity.is_redacted());
    }
    let characters = |pages: &BTreeMap<NonZeroU32, String>| -> usize {
        pages.values().map(|text| text.chars().count()).sum()
    };
    println!(
        "{}\n  {} pages, {} characters read, {} after redaction",
        fixture.path,
        original.len(),
        characters(&original),
        characters(&redacted),
    );
    println!("  {:>6}  {:>8}  label", "found", "redacted");
    for (label, (found, removed)) in &labels {
        println!("  {found:>6}  {removed:>8}  {label}");
    }

    assert_eq!(
        redacted.keys().collect::<Vec<_>>(),
        original.keys().collect::<Vec<_>>(),
        "redaction changed which pages carry text",
    );

    // Each redacted value is gone from its page: it shows there no more
    // often than it did, less the times it was redacted. The same value left
    // elsewhere on the page, below the threshold, is not a leak.
    let mut removed = BTreeMap::<(NonZeroU32, &str), usize>::new();
    let mut lost = BTreeMap::<NonZeroU32, usize>::new();
    for entity in outcome.audited.iter().filter(|entity| entity.is_redacted()) {
        let location = entity.location();
        let Some(page) = page_of(location) else {
            continue;
        };
        let value = original[&page]
            .get(location.range().expect("a pdf entity has a span").clone())
            .expect("a span is on its page's text");
        *lost.entry(page).or_default() += value.chars().count() + GAP_SLACK;
        if value.trim().chars().count() >= SHORTEST_CHECKED {
            *removed.entry((page, value)).or_default() += 1;
        }
    }
    let leaked: Vec<_> = removed
        .into_iter()
        .filter(|((page, value), times)| {
            let before = original[page].matches(value).count();
            let after = redacted[page].matches(value).count();
            after > before.saturating_sub(*times)
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "{} redacted values survive on their page: {leaked:#?}",
        leaked.len()
    );

    // Redaction removes text, never adds any, and removes no more than the
    // redacted values and the gaps beside them: the rest of the page survives.
    for (page, text) in &redacted {
        let before = original[page].chars().count();
        let after = text.chars().count();
        let allowed = lost.get(page).copied().unwrap_or_default();
        assert!(
            after <= before,
            "page {page}'s text grew from {before} to {after} characters",
        );
        assert!(
            before - after <= allowed,
            "page {page} lost {} characters, more than the {allowed} its redactions account for",
            before - after,
        );
    }
    Ok(())
}
