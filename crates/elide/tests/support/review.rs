//! Reports built by hand, and a reviewer's edits, for tests that apply them.

use elide::codec::Document;
use elide::entity::LabelRef;
use elide::modality::text::{Text, TextLocation};
use elide::report::Report;
use elide::review::Review;
use elide::{Orchestrator, PartId};

/// An empty report on `document`, which must have been decoded through a
/// format.
pub fn report_on(document: &Document) -> Report {
    Report::new(document.source().expect("decoded through a format"))
}

/// A report on `document` holding one entity a reviewer included in its own
/// content at `location` under `label`: one detection missed, redacted like
/// any detected one.
pub fn included(document: &Document, label: LabelRef, location: TextLocation) -> Report {
    let mut report = report_on(document);
    let mut review = Review::new(&report);
    review
        .part::<Text>(&PartId::root())
        .expect("a text part")
        .include(label, location);
    Orchestrator::new()
        .review(&mut report, &review, "reviewer")
        .expect("an include is accepted");
    report
}
