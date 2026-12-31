//! A removed value leaves no gap that measures it: through the whole pipeline,
//! the text after each value the shipped patterns find closes up to where the
//! value started, and the text before it stays where it was, however the
//! producer placed the text: each word its own text object, word spaces as
//! `TJ` numbers, justified, or a value split across text objects.

use elide::codec::{Document, FormatRegistry};
use elide::content::HiddenContentPolicy;
use elide::detection::Analyzer;
use elide::entity::{Label, LabelCatalog, LabelRef};
use elide::modality::text::Text;
use elide::primitive::UnitBoundingBox;
use elide::recognition::Scope;
use elide::recognition::pattern::{Pattern, PatternRecognizer, Variant};
use elide::redaction::operators::Remove;
use elide::redaction::{Anonymizer, Rule};
use elide::{Orchestrator, PartId, Result};
use elide_pdf::test_util;

use crate::support::orchestrator::{TestOrchestrator, default_text_analyzer};

/// How far apart, as a fraction of the page, two boxes' edges may be and still
/// be in one place: a step of the boxes' fixed scale either way.
const TOLERANCE: f64 = 2e-6;

/// The text before and after the values on each line of
/// [`test_util::placed_text`].
const LINES: [(&str, &str); 4] = [
    ("Reach", "with any"),
    ("Staging", "for verification"),
    ("The card", "is on file"),
    ("Mail", "today"),
];

/// An orchestrator that finds the shipped patterns and removes them all.
fn removing(registry: &FormatRegistry) -> Result<Orchestrator> {
    Ok(TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_text(
            default_text_analyzer()?,
            Anonymizer::new().with(Rule::fallback(Remove)),
        )
        .build())
}

/// An orchestrator that finds each of `words`, under a label of its own.
fn marking(registry: &FormatRegistry, words: &[&str]) -> Orchestrator {
    let recognizer = words
        .iter()
        .fold(PatternRecognizer::builder(), |builder, words| {
            let variant = Variant::new(format!(r"\b{words}\b")).expect("variant builds");
            let pattern = Pattern::builder()
                .with_name(*words)
                .with_labels(vec![LabelRef::new(*words)])
                .with_variants(vec![variant])
                .build()
                .expect("rule builds");
            builder.with_pattern(pattern)
        })
        .build()
        .expect("recognizer builds");
    let catalog: LabelCatalog = words
        .iter()
        .map(|words| Label::new(*words, *words))
        .collect();
    TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_scope(Scope::new().with_catalog(catalog))
        .with_text(
            Analyzer::new().with_recognizer(recognizer),
            Anonymizer::new(),
        )
        .build()
}

async fn decode(registry: &FormatRegistry, bytes: &[u8]) -> Result<Document> {
    registry
        .decode(bytes, "pdf", &HiddenContentPolicy::default())
        .await
}

/// Each entity `orchestrator` finds in the PDF `bytes`: its label, and the
/// first box it is drawn in.
async fn drawn(
    registry: &FormatRegistry,
    orchestrator: &Orchestrator,
    bytes: &[u8],
) -> Result<Vec<(LabelRef, UnitBoundingBox)>> {
    let mut document = decode(registry, bytes).await?;
    let report = orchestrator.analyze(&mut document).await?.report;
    let part = report.parts().get::<Text>(&PartId::root())?;
    Ok(part
        .entities()
        .iter()
        .map(|entity| (entity.label().clone(), entity.location().rects()[0]))
        .collect())
}

/// The box `words` is found in, among `found`.
fn of(found: &[(LabelRef, UnitBoundingBox)], words: &str) -> UnitBoundingBox {
    found
        .iter()
        .find(|(label, _)| label.as_str() == words)
        .unwrap_or_else(|| panic!("{words:?} is not found"))
        .1
}

/// Whether `a` and `b` start at one place on the page, within [`TOLERANCE`].
fn same(a: UnitBoundingBox, b: UnitBoundingBox) -> bool {
    (a.x() - b.x()).abs() <= TOLERANCE && (a.y() - b.y()).abs() <= TOLERANCE
}

#[tokio::test]
async fn text_after_a_removed_value_closes_up_to_where_it_started() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let source = test_util::placed_text();
    let removing = removing(&registry)?;
    let words: Vec<&str> = LINES
        .iter()
        .flat_map(|&(before, after)| [before, after])
        .collect();
    let marking = marking(&registry, &words);

    let values = drawn(&registry, &removing, &source).await?;
    let before = drawn(&registry, &marking, &source).await?;
    let mut document = decode(&registry, &source).await?;
    let _applied = removing.anonymize(&mut document).await?;
    let redacted = document.encode()?;
    let after = drawn(&registry, &marking, redacted.as_bytes()).await?;

    for (first, last) in LINES {
        let (was, is) = (of(&before, first), of(&after, first));
        assert!(same(is, was), "{first:?} moved from {was:?} to {is:?}");
        // Where the values on the line start: the first after the text before
        // them.
        let (label, value) = values
            .iter()
            .filter(|(_, value)| (value.y() - was.y()).abs() <= TOLERANCE && value.x() > was.x())
            .min_by(|(_, a), (_, b)| a.x().total_cmp(&b.x()))
            .unwrap_or_else(|| panic!("no value is found after {first:?}"));
        let is = of(&after, last);
        assert!(
            same(is, *value),
            "{last:?} is at {is:?}, not where the {label:?} started, at {value:?}"
        );
    }
    Ok(())
}
