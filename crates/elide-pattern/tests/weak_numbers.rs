//! End-to-end: number-shaped matches that are weak on their own clear the
//! acceptance cutoff only with evidence beside them. A Luhn-valid 9-digit run is
//! not a Canadian SIN without a SIN keyword, and a number is a monetary amount,
//! read whole, beside a currency code or symbol.

use elide_core::entity::{LabelCatalog, LabelRef, builtins};
use elide_core::modality::text::{Text, TextData};
use elide_core::primitive::ConfidenceThreshold;
use elide_core::recognition::{Context, Recognizer, Scope, Subject};
use elide_pattern::PatternRecognizer;

/// The `(label, value)` of every match in `text` the shipped patterns and
/// dictionaries accept.
async fn accepted(text: &str) -> Vec<(LabelRef, String)> {
    let recognizer = PatternRecognizer::builder()
        .with_builtin_patterns()
        .with_builtin_dictionaries()
        .build()
        .expect("recognizer builds");
    let scope = Scope::new().with_catalog(LabelCatalog::with_builtins());
    let ctx = Context::new(&scope);
    let subject = Subject::<Text>::new(TextData::new(text.to_owned()));
    Recognizer::<Text>::recognize(&recognizer, &subject, &ctx)
        .await
        .expect("recognize")
        .into_iter()
        .filter(|e| ConfidenceThreshold::BASELINE.passes(e.confidence()))
        .map(|e| {
            let range = e.location().range().expect("text location");
            (e.label().clone(), text[range.clone()].to_owned())
        })
        .collect()
}

fn values(found: &[(LabelRef, String)], label: &LabelRef) -> Vec<String> {
    found
        .iter()
        .filter(|(found, _)| found == label)
        .map(|(_, value)| value.clone())
        .collect()
}

#[tokio::test]
async fn a_grouped_sin_needs_its_keyword() {
    let id = builtins::GOVERNMENT_ID.to_ref();
    // `113 630 404` passes Luhn, but bare it is any 9-digit number.
    assert!(values(&accepted("113 630 404").await, &id).is_empty());
    assert!(values(&accepted("113-630-404").await, &id).is_empty());
    assert_eq!(
        values(&accepted("SIN: 113 630 404").await, &id),
        ["113 630 404"]
    );
}

#[tokio::test]
async fn a_decimal_beside_a_currency_is_one_amount() {
    let found = accepted("1.6 USD").await;
    assert_eq!(values(&found, &builtins::MONETARY_AMOUNT.to_ref()), ["1.6"]);
    assert_eq!(values(&found, &builtins::CURRENCY.to_ref()), ["USD"]);
}

#[tokio::test]
async fn a_currency_symbol_lifts_the_amount_beside_it() {
    let amount = builtins::MONETARY_AMOUNT.to_ref();
    let currency = builtins::CURRENCY.to_ref();
    for text in ["$14.127", "Paid $14.127 today"] {
        let found = accepted(text).await;
        assert_eq!(values(&found, &amount), ["14.127"], "{text}");
        assert_eq!(values(&found, &currency), ["$"], "{text}");
    }
    // The comma-decimal variant also reads the `234,50` inside; the detection
    // pipeline fuses overlapping matches of one label, so the whole number is
    // what matters here.
    let found = accepted("€ 1.234,50").await;
    assert!(values(&found, &amount).contains(&"1.234,50".to_owned()));
    assert_eq!(values(&found, &currency), ["€"]);
    // A sign with no number beside it is not money.
    assert!(values(&accepted("echo $HOME").await, &currency).is_empty());
}
