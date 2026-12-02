//! A reviewer's edits, for tests that apply a reviewed report.

use elide::entity::LabelRef;
use elide::modality::text::{Text, TextLocation};
use elide::report::Report;
use elide::review::Review;
use elide::{Orchestrator, PartId};

/// A report on the document named `document` holding one entity a reviewer
/// included in its own content at `location` under `label`: one detection
/// missed, redacted like any detected one.
pub fn included(document: &str, label: LabelRef, location: TextLocation) -> Report {
    let mut report = Report::new(document);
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
