//! End-to-end analyzer test: two recognizers find overlapping `PHONE_NUMBER`s;
//! the analyzer fuses them, and a `ThresholdLayer` drops a low-confidence
//! stray.

use std::assert_matches;
use std::ops::Range;

use elide::audit::recognition::Pattern;
use elide::detection::Analyzer;
use elide::detection::filter::{CatalogLayer, ThresholdLayer};
use elide::detection::overlap::{FuseLayer, ReconcileLayer, SubsumeLayer};
use elide::recognition::decorator::calibrated::{Calibrated, Calibration};
use elide_core::Component;
use elide_core::audit::AuditKind;
use elide_core::audit::detection::Dropped;
use elide_core::audit::recognition::PatternRule;
use elide_core::entity::{Entity, Label, LabelCatalog, LabelRef};
use elide_core::mocks::MockRecognizer;
use elide_core::primitive::{ComponentId, Confidence, Multiplier};
use elide_core::recognition::Scope;

use crate::support::{SourceRef, Text, TextData, TextLocation};

/// What a recognizer reports: a label over a span, with a confidence.
struct Found(&'static str, Range<usize>, f32);

/// Builds an entity carrying one recognition event, the way the `recognizer`
/// would on finding `found`.
fn detected(recognizer: &str, Found(label, span, conf): Found) -> Entity<Text> {
    let label = LabelRef::new(label.to_owned());
    let location = TextLocation::inline(span);
    let confidence = Confidence::new(conf).unwrap();
    Entity::new(
        confidence,
        Pattern::new(
            ComponentId::new(recognizer.to_owned(), "1"),
            label.clone(),
            location,
            PatternRule {
                name: label.as_str().into(),
                ..PatternRule::default()
            },
        ),
    )
}

/// Like [`detected`], but the location also carries a raw source reference, the
/// pointer a source-mapping codec (markup, DOCX) attaches on lift.
fn detected_with_source(recognizer: &str, found: Found, source: SourceRef) -> Entity<Text> {
    let mut entity = detected(recognizer, found);
    entity.lift(entity.location().clone().with_source([source]));
    entity
}

/// A request [`Scope`] whose catalog declares exactly `ids`, the labels a test
/// wants to survive the analyzer's output cull. (The mock recognizer emits its
/// list regardless of the catalog; the catalog gates what is kept.)
fn scope_for(ids: &[&str]) -> Scope {
    let catalog: LabelCatalog = ids.iter().map(|id| Label::new(*id, *id)).collect();
    Scope::new().with_catalog(catalog)
}

#[tokio::test]
async fn analyze_fuses_resolves_filters() {
    // Recognizer A: a phone at 10..22 and a weak stray at 40..44.
    let a = MockRecognizer::new(vec![
        detected("pattern", Found("PHONE_NUMBER", 10..22, 0.8)),
        detected("pattern", Found("WEAK", 40..44, 0.1)),
    ]);
    // Recognizer B: the same phone, slightly wider, higher confidence.
    let b = MockRecognizer::new(vec![detected("ner", Found("PHONE_NUMBER", 10..23, 0.95))]);

    let analyzer = Analyzer::<Text>::new()
        .with_recognizer(a)
        .with_recognizer(b)
        .with_layer(FuseLayer::max())
        .with_layer(ReconcileLayer::structural())
        .with_layer(ThresholdLayer::default());

    let entities = analyzer
        .analyze(TextData::new(""), &scope_for(&["PHONE_NUMBER", "WEAK"]))
        .await
        .unwrap()
        .entities;

    // The two PHONE_NUMBER detections fused into one; the weak stray was
    // dropped below the 0.35 baseline.
    let [phone, weak] = entities.as_slice() else {
        panic!("one finding, one drop: {entities:?}");
    };
    assert_eq!(*weak.label(), LabelRef::new("WEAK"));
    assert_eq!(
        weak.audit().dropped(),
        Some(&Dropped::rejected(ThresholdLayer::default().id()))
    );
    assert_eq!(*phone.label(), LabelRef::new("PHONE_NUMBER"));
    // Fusion kept the higher-confidence, larger span and recorded both
    // recognitions plus a fusion event.
    assert_eq!(phone.confidence(), Confidence::new(0.95).unwrap());
    assert_eq!(*phone.location(), TextLocation::inline(10..23));
    assert_eq!(phone.audit().recognizers().count(), 2);
    // The trail: 2 recognition events + 1 fusion event.
    assert_eq!(phone.audit().events().len(), 3);
    let last = phone.audit().events().last().unwrap();
    assert_matches!(
        last.kind,
        AuditKind::Fused(ref d) if d.strategy.name == "max");
    assert_eq!(phone.audit().final_confidence(), Some(phone.confidence()));
}

#[tokio::test]
async fn fusion_keeps_both_operands_source_refs() {
    // Two overlapping detections of the same label, each carrying a distinct raw
    // source reference (as a markup/DOCX codec would attach). Reconciliation
    // fuses them; the surviving entity must keep *both* source refs, normalized
    //, so a client can still point at every source run behind the fused span.
    let a = MockRecognizer::new(vec![detected_with_source(
        "pattern",
        Found("PHONE_NUMBER", 10..22, 0.8),
        SourceRef::in_part(200..212, "word/document.xml"),
    )]);
    let b = MockRecognizer::new(vec![detected_with_source(
        "ner",
        Found("PHONE_NUMBER", 10..23, 0.95),
        SourceRef::in_part(300..313, "word/header1.xml"),
    )]);

    let analyzer = Analyzer::<Text>::new()
        .with_recognizer(a)
        .with_recognizer(b)
        .with_layer(FuseLayer::max());

    let mut entities = analyzer
        .analyze(TextData::new(""), &scope_for(&["PHONE_NUMBER"]))
        .await
        .unwrap()
        .entities;

    assert_eq!(entities.len(), 1);
    let phone = entities.pop().unwrap();
    // Both source refs survive the fusion, in canonical (part-then-range) order.
    assert_eq!(
        phone.location().source_refs(),
        &[
            SourceRef::in_part(200..212, "word/document.xml"),
            SourceRef::in_part(300..313, "word/header1.xml"),
        ][..]
    );
}

#[tokio::test]
async fn analyze_stamps_language_from_recognized_range() {
    use elide_core::primitive::LanguageTag;

    // An entity carrying a recognized_range (where it was found in the text).
    let found = Pattern::new(
        ComponentId::new("t", "1"),
        "PERSON",
        TextLocation::inline(0..5),
        PatternRule::default(),
    )
    .with_recognized_range(0..5);
    let e = Entity::new(Confidence::new(0.9).unwrap(), found);

    let analyzer = Analyzer::<Text>::new().with_recognizer(MockRecognizer::new(vec![e]));

    // The caller asserts the document language; it applies span-less (whole
    // payload), so every ranged entity is attributed to it.
    let de = LanguageTag::parse("de").unwrap();
    let scope = scope_for(&["PERSON"]).with_language(de);

    let entities = analyzer
        .analyze(TextData::new("hello"), &scope)
        .await
        .unwrap()
        .entities;
    assert_eq!(entities.len(), 1);
    assert_eq!(
        entities[0].language().map(|l| l.primary_subtag()),
        Some("de")
    );
}

/// Each recognizer is calibrated on its own, per label, before the layers see
/// its findings: two recognizers finding one label scale apart.
#[tokio::test]
async fn each_recognizer_is_calibrated_on_its_own() {
    let patterns = MockRecognizer::new(vec![detected("pattern", Found("PHONE_NUMBER", 0..4, 1.0))]);
    let ner = MockRecognizer::new(vec![
        detected("ner", Found("PERSON", 5..9, 1.0)),
        detected("ner", Found("PHONE_NUMBER", 10..14, 0.9)),
    ]);
    let analyzer = Analyzer::<Text>::new()
        .with_recognizer(Calibrated::new(
            patterns,
            Calibration::scale(Multiplier::new(0.5).unwrap()),
        ))
        .with_recognizer(Calibrated::new(
            ner,
            Calibration::default()
                .with_label(LabelRef::new("PERSON"), Multiplier::new(0.8).unwrap()),
        ));

    let mut entities = analyzer
        .analyze(
            TextData::new("0123 Jane 4567"),
            &scope_for(&["PHONE_NUMBER", "PERSON"]),
        )
        .await
        .unwrap()
        .entities;
    entities.sort_by_key(|entity| entity.location().range().map(|range| range.start));

    // pattern 1.0 * 0.5; ner's PERSON 1.0 * 0.8; ner's PHONE_NUMBER unscaled.
    let confidences: Vec<_> = entities.iter().map(|entity| entity.confidence()).collect();
    assert_eq!(
        confidences,
        [0.5, 0.8, 0.9].map(|c| Confidence::new(c).unwrap())
    );
}

/// Neither reconciliation nor subsumption lets an out-of-catalog `IBAN` take
/// the in-catalog `DRIVERS_LICENSE` match it contains down with it when the
/// catalog culls the `IBAN`: nothing the caller asked for is dropped in favor
/// of something they did not.
#[tokio::test]
async fn an_out_of_catalog_container_subsumes_nothing() {
    let recognizer = MockRecognizer::new(vec![
        detected("pattern", Found("IBAN", 0..27, 0.85)),
        detected("pattern", Found("DRIVERS_LICENSE", 0..4, 0.4)),
        detected("pattern", Found("GOVERNMENT_ID", 40..51, 0.85)),
    ]);
    let catalog: LabelCatalog = [
        Label::new("DRIVERS_LICENSE", "driver's license"),
        Label::new("GOVERNMENT_ID", "government id"),
    ]
    .into_iter()
    .collect();

    let analyzer = Analyzer::<Text>::new()
        .with_recognizer(recognizer)
        .with_layer(FuseLayer::max())
        .with_layer(ReconcileLayer::structural())
        .with_layer(SubsumeLayer::new())
        .with_layer(ThresholdLayer::default());

    let scope = Scope::new().with_catalog(catalog);
    let analysis = analyzer.analyze(TextData::new(""), &scope).await.unwrap();
    let [prefix, ssn, iban] = analysis.entities.as_slice() else {
        panic!("two findings, one drop: {:?}", analysis.entities);
    };

    assert_eq!(*prefix.label(), LabelRef::new("DRIVERS_LICENSE"));
    assert!(!prefix.is_suppressed());
    assert_eq!(*ssn.label(), LabelRef::new("GOVERNMENT_ID"));
    assert!(!ssn.is_suppressed());
    assert_eq!(*iban.label(), LabelRef::new("IBAN"));
    assert_eq!(
        iban.audit().dropped(),
        Some(&Dropped::rejected(CatalogLayer.id()))
    );
}

/// A finding nested in one at least as confident is dropped in its favor by a
/// subsume layer.
#[tokio::test]
async fn a_nested_finding_is_subsumed() {
    let recognizer = MockRecognizer::new(vec![
        detected("dictionary", Found("NATIONALITY", 0..7, 0.4)),
        detected("dictionary", Found("CURRENCY", 0..13, 0.4)),
    ]);
    let analyzer = Analyzer::<Text>::new()
        .with_recognizer(recognizer)
        .with_layer(ReconcileLayer::structural())
        .with_layer(SubsumeLayer::new());

    let analysis = analyzer
        .analyze(TextData::new(""), &scope_for(&["NATIONALITY", "CURRENCY"]))
        .await
        .unwrap();
    let [currency, nationality] = analysis.entities.as_slice() else {
        panic!("one finding, one drop: {:?}", analysis.entities);
    };
    assert_eq!(*currency.label(), LabelRef::new("CURRENCY"));
    assert!(!currency.is_suppressed());
    let lost = nationality.audit().dropped().expect("subsumed");
    assert_eq!(lost.by.name, "subsume");
    assert_eq!(lost.superseded_by, Some(currency.id()));
}
