//! End-to-end: number-shaped matches that are weak on their own clear the
//! acceptance cutoff only with evidence beside them. No shipped pattern accepts
//! a random number in a shape many identifiers share, a Luhn-valid 9-digit run is
//! not a Canadian SIN without a SIN keyword, and a number is a monetary amount,
//! read whole, beside a currency code or symbol.

use std::collections::BTreeSet;

use elide_core::entity::{LabelCatalog, LabelRef, builtins};
use elide_core::modality::text::{Text, TextData};
use elide_core::primitive::ConfidenceThreshold;
use elide_core::recognition::{Context, Recognizer, Scope, Subject};
use elide_pattern::{PatternRecognizer, patterns};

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
async fn an_ssn_needs_its_keyword_unless_dashed() {
    let id = builtins::GOVERNMENT_ID.to_ref();
    assert_eq!(values(&accepted("123-45-6789").await, &id), ["123-45-6789"]);
    for value in ["123 45 6789", "123.45.6789", "123-45 6789", "123 45-6789"] {
        assert!(values(&accepted(value).await, &id).is_empty(), "{value}");
        assert_eq!(
            values(&accepted(&format!("SSN: {value}")).await, &id),
            [value],
            "{value}",
        );
    }
}

#[tokio::test]
async fn a_grouped_npi_needs_its_keyword() {
    let id = builtins::MEDICAL_ID.to_ref();
    // A year and two amounts in a table row read as `2013 850 849`, which passes
    // the NPI checksum.
    assert!(values(&accepted("2013 850 849").await, &id).is_empty());
    assert!(values(&accepted("2013-850-849").await, &id).is_empty());
    assert_eq!(
        values(&accepted("NPI: 2013 850 849").await, &id),
        ["2013 850 849"]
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

#[tokio::test]
async fn a_currency_lifts_only_the_amount_beside_it() {
    // A financial table read row by row: the per-share figures sit a few words
    // after the dollar amounts above them, but no `$` is beside them.
    let text = "Cash dividends paid $ 1,635 $ 1,555 $ 1,500 $ 1,431 $ 1,398 $ 1,380 \
                Per share 2.36 2.20 2.10 2.04 2.00 1.92";
    // The grouped and bare variants both read each amount; the detection
    // pipeline fuses them, so the distinct values are what matter here.
    let amounts: BTreeSet<_> = values(&accepted(text).await, &builtins::MONETARY_AMOUNT.to_ref())
        .into_iter()
        .collect();
    assert_eq!(
        amounts,
        BTreeSet::from(["1,635", "1,555", "1,500", "1,431", "1,398", "1,380"].map(String::from))
    );
}

/// How a number is written: its digit groups, and the separator between them.
struct Shape {
    groups: Vec<usize>,
    separator: char,
    /// Patterns this shape may still pass.
    exempt: Vec<&'static str>,
}

impl Shape {
    /// `digits` digits run together.
    fn bare(digits: usize) -> Self {
        Self::grouped(&[digits], ' ')
    }

    /// Digit `groups` joined by `separator` (`&[3, 3, 3], ' '` is `123 456 789`).
    fn grouped(groups: &[usize], separator: char) -> Self {
        Self {
            groups: groups.to_vec(),
            separator,
            exempt: Vec::new(),
        }
    }

    /// Lets `pattern` pass this shape.
    fn except(mut self, pattern: &'static str) -> Self {
        self.exempt.push(pattern);
        self
    }

    /// The number of digits.
    fn digits(&self) -> usize {
        self.groups.iter().sum()
    }

    /// Whether `pattern` may pass this shape.
    fn exempts(&self, pattern: &str) -> bool {
        self.exempt.contains(&pattern)
    }

    /// `count` random numbers in this shape, from a fixed seed so every run sees
    /// the same ones.
    fn draw(&self, count: usize) -> Vec<String> {
        let mut state = 0x5eed_u64 ^ self.digits() as u64;
        let mut digit = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            char::from(b'0' + u8::try_from((state >> 33) % 10).expect("a digit"))
        };
        (0..count)
            .map(|_| {
                self.groups
                    .iter()
                    .map(|&len| (0..len).map(|_| digit()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join(&self.separator.to_string())
            })
            .collect()
    }
}

/// Number shapes many identifiers share: a bare run, or a grouping phone,
/// account, and order numbers use too. A shape that is one identifier's own
/// (`123-45-6789`, `YYMMDD-NNNN`) is not here: it is evidence by itself.
fn shared_shapes() -> impl Iterator<Item = Shape> {
    let rest = [
        // A Luhn-valid card number is strong evidence on its own, and 13 digits
        // is the shortest card.
        Shape::bare(13).except("credit-card"),
        Shape::grouped(&[2, 3], '-'),
        Shape::grouped(&[3, 3, 3], ' '),
        Shape::grouped(&[3, 3, 3], '-'),
        Shape::grouped(&[3, 3, 4], ' '),
        Shape::grouped(&[3, 3, 4], '-'),
        Shape::grouped(&[3, 2, 4], ' '),
        Shape::grouped(&[3, 2, 4], '.'),
        Shape::grouped(&[4, 3, 3], ' '),
        Shape::grouped(&[4, 3, 3], '-'),
        Shape::grouped(&[4, 4, 4], ' '),
        Shape::grouped(&[4, 4, 4], '-'),
    ];
    (5..=12).map(Shape::bare).chain(rest)
}

/// Random numbers drawn for each shape.
const DRAWS: usize = 300;

#[tokio::test]
async fn no_pattern_accepts_a_random_number_in_a_shared_shape() {
    let scope = Scope::new();
    let ctx = Context::new(&scope);
    let mut accepted = Vec::new();
    for pattern in patterns::all() {
        let name = pattern.name.clone();
        let recognizer = PatternRecognizer::builder()
            .with_pattern(pattern)
            .build()
            .expect("recognizer builds");
        for shape in shared_shapes() {
            if shape.exempts(&name) {
                continue;
            }
            // One number per line, between words that are no rule's keyword.
            let text = shape
                .draw(DRAWS)
                .iter()
                .map(|number| format!("ref {number} ok"))
                .collect::<Vec<_>>()
                .join("\n");
            let subject = Subject::<Text>::new(TextData::new(text.clone()));
            let entities = Recognizer::<Text>::recognize(&recognizer, &subject, &ctx)
                .await
                .expect("recognize");
            accepted.extend(
                entities
                    .iter()
                    .filter(|e| ConfidenceThreshold::BASELINE.passes(e.confidence()))
                    .map(|e| {
                        let range = e.location().range().expect("text location");
                        format!("{name}: {}", &text[range.clone()])
                    }),
            );
        }
    }
    assert!(
        accepted.is_empty(),
        "patterns accepted random numbers with no context: {accepted:#?}",
    );
}
