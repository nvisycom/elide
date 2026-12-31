//! Real documents, each page compared as [`super`] compares a case's.
//!
//! The documents are those [`corpus`] gives. A document or page the codec
//! doesn't read from its text layer (one it can't open or rebuild, or whose
//! text it refuses or can't place, which it redacts from its render instead)
//! is passed over and counted, as is a glyph placed alike but read unlike. One
//! PDFium can't read fails, and so does a fetched corpus none of whose pages is
//! compared.
//!
//! [`corpus`]: crate::test_util::corpus

use std::fs;

use super::{Comparison, hidden, placed, reads_programs, rebuilt, theirs, widths_alike};
use crate::content::text::Text;
use crate::pdf::Pdf;
use crate::test_util::corpus;

/// The most disagreements reported of one page.
const MAX_REPORTED: usize = 5;

/// What comparing one document came to.
#[derive(Default)]
struct Outcome {
    /// Pages compared.
    compared: usize,
    /// Pages passed over, each with why.
    passed_over: Vec<(u32, String)>,
    /// Disagreements, each on its page.
    errors: Vec<(u32, String)>,
    /// Glyphs placed alike but read unlike, each on its page.
    readings: Vec<(u32, String)>,
}

/// How one document was read.
enum Reading {
    /// The codec doesn't read it from its text layer, and why.
    Unread(String),
    /// What comparing its pages came to.
    Compared(Outcome),
}

/// Compare every page of the document `bytes`, unless the codec doesn't read it
/// from its text layer.
///
/// # Errors
///
/// Why it can't be compared: PDFium can't read it, or reads fewer pages.
fn document(bytes: &[u8]) -> Result<Reading, String> {
    let unread = |why: String| Ok(Reading::Unread(why));
    let source = match Pdf::open(bytes) {
        Ok(source) => source,
        Err(e) => return unread(format!("it can't be opened: {e}")),
    };
    let rebuilt = match rebuilt(&source) {
        Ok(rebuilt) => rebuilt,
        Err(why) => return unread(why),
    };
    let blocks = match rebuilt.read(Text) {
        Ok(blocks) => blocks,
        Err(e) => return unread(format!("the reader refuses it: {e}")),
    };
    let rebuilt_pages = theirs(&rebuilt)?;
    let source_pages = if widths_alike(source.doc()) && reads_programs(source.doc()) {
        Some(theirs(&source)?)
    } else {
        None
    };
    let mut outcome = Outcome::default();
    for block in &blocks {
        let page = block.page;
        if block.unplaced {
            outcome
                .passed_over
                .push((page, "its glyphs can't be placed".into()));
            continue;
        }
        // A page the reader places nothing on is compared too: text PDFium
        // reads there is text the reader lost.
        let ours = placed(block)?;
        let index = page as usize - 1;
        let theirs = rebuilt_pages
            .get(index)
            .ok_or_else(|| format!("PDFium reads no page {page}"))?;
        let mut errors = Vec::new();
        let mut readings = Vec::new();
        Comparison {
            ours: &ours,
            theirs,
            hidden: hidden(block),
        }
        .rebuilt(&mut errors, &mut readings);
        outcome
            .readings
            .extend(readings.into_iter().take(MAX_REPORTED).map(|r| (page, r)));
        let mut found: Vec<String> = errors.drain(..).map(|e| format!("(rebuilt) {e}")).collect();
        if let Some(theirs) = source_pages.as_ref().and_then(|pages| pages.get(index)) {
            Comparison {
                ours: &ours,
                theirs,
                hidden: hidden(block),
            }
            .source(&mut errors);
            found.extend(errors.into_iter().map(|e| format!("(source) {e}")));
        }
        outcome.compared += 1;
        let more = found.len().saturating_sub(MAX_REPORTED);
        outcome
            .errors
            .extend(found.into_iter().take(MAX_REPORTED).map(|e| (page, e)));
        if more > 0 {
            outcome.errors.push((page, format!("and {more} more")));
        }
    }
    Ok(Reading::Compared(outcome))
}

/// The reader places every glyph of every page of the corpus the codec reads
/// from its text layer where PDFium does.
#[test]
#[ignore = "requires the native PDFium library and the corpus scripts/pdf/fetch-corpus.py fetches"]
fn documents_are_placed_as_pdfium_places_them() {
    let fetched = corpus::fetched();
    let generated = corpus::generated();
    let fetched_count = fetched.len();
    let (mut documents, mut compared, mut passed_over, mut read_unlike) = (0, 0, 0, 0);
    let mut fetched_compared = 0;
    let mut report = Vec::new();
    let mut failures = Vec::new();
    for (index, path) in [fetched, generated].concat().into_iter().enumerate() {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = fs::read(&path).unwrap();
        documents += 1;
        let outcome = match document(&bytes) {
            Ok(Reading::Compared(outcome)) => outcome,
            Ok(Reading::Unread(why)) => {
                report.push(format!("{name}: passed over: {why}"));
                continue;
            }
            Err(why) => {
                failures.push(format!("{name}: {why}"));
                continue;
            }
        };
        compared += outcome.compared;
        if index < fetched_count {
            fetched_compared += outcome.compared;
        }
        read_unlike += outcome.readings.len();
        for (page, reading) in &outcome.readings {
            report.push(format!("{name} p{page}: read unlike: {reading}"));
        }
        passed_over += outcome.passed_over.len();
        for (page, why) in &outcome.passed_over {
            report.push(format!("{name} p{page}: passed over: {why}"));
        }
        failures.extend(
            outcome
                .errors
                .into_iter()
                .map(|(page, error)| format!("{name} p{page}: {error}")),
        );
    }
    println!(
        "{documents} documents, {compared} pages compared, {passed_over} passed over, \
         {read_unlike} glyphs read unlike\n{}",
        report.join("\n")
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(
        fetched_compared > 0,
        "no page of the fetched corpus was compared"
    );
}
