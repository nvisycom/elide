//! A redaction certificate read from an applied report: each finding withheld,
//! each left visible and why, and the review behind them, with no value.

use elide::certificate::{Action, Certificate, Disclosure};
use elide::codec::FormatRegistry;
use elide::entity::builtins;
use elide::modality::text::{Text, TextLocation};
use elide::redaction::operators::{Clamp, Keep, Remove, WithFallback};
use elide::redaction::{Anonymizer, Attribution, HiddenContentPolicy, LeakProfile, Rule};
use elide::report::{AppliedReport, Report};
use elide::review::Review;
use elide::{ErrorKind, Orchestrator, RegistryDocumentExt, Result};

use crate::support::orchestrator::{TestOrchestrator, build_analyzer};

const DOC: &str = "notes.txt";
const TEXT: &str = "ana@example.com bo@example.com cy@example.com 4417";

/// Emails are removed and fax numbers kept; no rule covers anything else.
fn orchestrator() -> Result<Orchestrator> {
    let anonymizer = Anonymizer::<Text>::new()
        .with(Rule::label(builtins::EMAIL_ADDRESS.to_ref(), Remove))
        .with(Rule::label(builtins::FAX_NUMBER.to_ref(), Keep));
    Ok(TestOrchestrator::bare()
        .with_text(build_analyzer::<Text>()?, anonymizer)
        .build())
}

/// The three emails analyzed, the second suppressed, the third relabeled to
/// a fax number, and `4417` included as an account number, then applied.
async fn applied() -> Result<(Report, AppliedReport)> {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = orchestrator()?;
    let mut document = registry
        .document(DOC, TEXT, HiddenContentPolicy::default())
        .await?;
    let mut report = orchestrator.analyze(&mut document).await?.report;
    let part = document.id();
    let mut emails: Vec<_> = report
        .parts()
        .get::<Text>(&part)?
        .entities()
        .iter()
        .filter(|entity| {
            entity.label() == &builtins::EMAIL_ADDRESS.to_ref() && !entity.is_suppressed()
        })
        .map(|entity| {
            (
                entity.location().range().map(|span| span.start),
                entity.id(),
            )
        })
        .collect();
    emails.sort_unstable();
    assert_eq!(emails.len(), 3, "each email is found");

    let mut review = Review::new(&report);
    review
        .part::<Text>(&part)?
        .because(Attribution::freeform("a public address"))
        .suppress(emails[1].1);
    review
        .part::<Text>(&part)?
        .because(Attribution::freeform("a fax line"))
        .relabel(emails[2].1, builtins::FAX_NUMBER.to_ref());
    review
        .part::<Text>(&part)?
        .because(Attribution::freeform("an account number"))
        .include(
            builtins::BANK_ACCOUNT.to_ref(),
            TextLocation::inline(46..50),
        );
    orchestrator.review(&mut report, &review, "reviewer")?;
    let reviewed = serde_json::to_string(&report).expect("a report serializes");
    let restored: Report = orchestrator.schema().read(
        &report.digest(),
        &mut serde_json::Deserializer::from_str(&reviewed),
    )?;
    let applied = orchestrator.anonymize_with(&mut document, restored).await?;
    Ok((report, applied))
}

#[tokio::test]
async fn a_certificate_shows_what_was_withheld_and_what_was_left_visible() -> Result<()> {
    let (_, applied) = applied().await?;
    let certificate = applied.certificate();

    assert_eq!(certificate.report, applied.id());
    assert_eq!(certificate.digest, applied.digest());
    let [document] = certificate.documents.as_slice() else {
        panic!("one document");
    };
    assert_eq!(document.name, DOC);

    let [withheld] = document.withheld.as_slice() else {
        panic!("only the first email is withheld");
    };
    assert_eq!(withheld.finding.label, builtins::EMAIL_ADDRESS.to_ref());
    assert_eq!(withheld.finding.page, None);
    assert!(document.pages().is_empty(), "text has no pages");
    assert_eq!(withheld.selection.operator.name, "remove");
    assert_eq!(withheld.leak_profile, LeakProfile::Irrecoverable);

    let why: Vec<_> = document
        .disclosed
        .iter()
        .map(|disclosed| (disclosed.finding.label.clone(), &disclosed.why))
        .collect();
    let [
        (suppressed, Disclosure::Suppressed),
        (kept, Disclosure::Kept { selection }),
        (unmatched, Disclosure::Unmatched),
    ] = why.as_slice()
    else {
        panic!("a suppressed, a kept, and an unmatched finding, in order: {why:?}");
    };
    assert_eq!(*suppressed, builtins::EMAIL_ADDRESS.to_ref());
    assert_eq!(*kept, builtins::FAX_NUMBER.to_ref());
    assert_eq!(selection.operator.name, "keep");
    assert_eq!(*unmatched, builtins::BANK_ACCOUNT.to_ref());
    Ok(())
}

/// An operator with a fallback is judged by the side that ran: a clamped
/// number is withheld though the fallback would have kept it, and an email the
/// clamp declined is kept.
#[tokio::test]
async fn a_certificate_judges_a_fallback_by_the_side_that_ran() -> Result<()> {
    let clamp_or_keep = || WithFallback::new(Clamp::new().with_ceiling(90.0, "over 90"), Keep);
    let anonymizer = Anonymizer::<Text>::new()
        .with(Rule::label(
            builtins::EMAIL_ADDRESS.to_ref(),
            clamp_or_keep(),
        ))
        .with(Rule::label(
            builtins::BANK_ACCOUNT.to_ref(),
            clamp_or_keep(),
        ));
    let orchestrator = TestOrchestrator::bare()
        .with_text(build_analyzer::<Text>()?, anonymizer)
        .build();
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .document(DOC, TEXT, HiddenContentPolicy::default())
        .await?;
    let mut report = orchestrator.analyze(&mut document).await?.report;
    let mut review = Review::new(&report);
    review.part::<Text>(&document.id())?.include(
        builtins::BANK_ACCOUNT.to_ref(),
        TextLocation::inline(46..50),
    );
    orchestrator.review(&mut report, &review, "reviewer")?;
    let applied = orchestrator.anonymize_with(&mut document, report).await?;
    let certificate = applied.certificate();
    let [document] = certificate.documents.as_slice() else {
        panic!("one document");
    };

    let [withheld] = document.withheld.as_slice() else {
        panic!("only the clamped number is withheld");
    };
    assert_eq!(withheld.finding.label, builtins::BANK_ACCOUNT.to_ref());
    assert_eq!(withheld.selection.leak_profile, LeakProfile::Exposed);
    assert_eq!(withheld.leak_profile, LeakProfile::Partial);
    assert_eq!(document.disclosed.len(), 3);
    assert!(
        document
            .disclosed
            .iter()
            .all(|disclosed| matches!(disclosed.why, Disclosure::Kept { .. })),
        "each email the clamp declined is kept"
    );
    Ok(())
}

#[tokio::test]
async fn a_certificate_records_each_review_decision_and_its_reviewer() -> Result<()> {
    let (_, applied) = applied().await?;
    let certificate = applied.certificate();
    let document = &certificate.documents[0];

    let decisions: Vec<_> = document
        .decisions
        .iter()
        .map(|d| (&d.action, d.reason.clone()))
        .collect();
    let reason = |text| Some(Attribution::freeform(text).into());
    assert_eq!(
        decisions,
        [
            (&Action::Suppress, reason("a public address")),
            (
                &Action::Relabel {
                    from: builtins::EMAIL_ADDRESS.to_ref(),
                    to: builtins::FAX_NUMBER.to_ref(),
                },
                reason("a fax line")
            ),
            (&Action::Include, reason("an account number")),
        ]
    );
    assert!(document.decisions.iter().all(|d| d.by == "reviewer"));
    // Each decision names the finding it was about, which is listed as left
    // visible (the suppression, the relabel to a kept fax number, and the
    // unmatched inclusion).
    for decision in &document.decisions {
        assert!(
            document
                .disclosed
                .iter()
                .any(|disclosed| disclosed.finding.id == decision.id),
            "{decision:?} names no disclosed finding"
        );
    }

    let reviewers = document.reviewers();
    let [reviewer] = reviewers.as_slice() else {
        panic!("one reviewer");
    };
    assert!(
        document.redacted_at >= Some(reviewer.last),
        "the output is written after the review"
    );
    assert_eq!(reviewer.by, "reviewer");
    assert_eq!(reviewer.decisions, 3);
    assert!(reviewer.first <= reviewer.last);
    Ok(())
}

#[tokio::test]
async fn a_certificate_carries_no_withheld_value() -> Result<()> {
    let (_, applied) = applied().await?;
    // Ids, digests and timestamps are generated, and a withheld value such as
    // `4417` can occur in them by chance, so they are taken out before the
    // search.
    let mut certificate =
        serde_json::to_value(applied.certificate()).expect("a certificate serializes");
    strip_generated(&mut certificate);
    let json = certificate.to_string();
    for value in [
        "ana@example.com",
        "bo@example.com",
        "cy@example.com",
        "4417",
    ] {
        assert!(!json.contains(value), "{value} leaked into {json}");
    }
    Ok(())
}

#[tokio::test]
async fn a_certificate_reads_back_as_it_was_written() -> Result<()> {
    let (_, applied) = applied().await?;
    let certificate = applied.certificate();
    let json = serde_json::to_string(&certificate).expect("a certificate serializes");
    let read: Certificate = serde_json::from_str(&json).expect("a certificate deserializes");
    assert_eq!(read, certificate);
    Ok(())
}

#[tokio::test]
async fn an_applied_report_is_restored_only_as_one() -> Result<()> {
    let (report, applied) = applied().await?;
    assert_ne!(applied.digest(), report.digest());
    let json = serde_json::to_string(&applied).expect("an applied report serializes");
    let orchestrator = orchestrator()?;
    let schema = orchestrator.schema();

    let restored: AppliedReport = schema.read(
        &applied.digest(),
        &mut serde_json::Deserializer::from_str(&json),
    )?;
    assert_eq!(restored.certificate(), applied.certificate());

    let Err(error) = schema.read::<Report, _>(
        &applied.digest(),
        &mut serde_json::Deserializer::from_str(&json),
    ) else {
        panic!("an applied report is not restored as one to review");
    };
    assert_eq!(error.kind(), ErrorKind::Integrity);
    Ok(())
}

/// Remove every value the run generates from `value`, at any depth: the
/// string-valued `id`, `report` and `digest` fields (UUIDs and digests) and
/// `at` and `redacted_at` fields (timestamps). A part path, an array, is kept.
fn strip_generated(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.retain(|key, field| {
                !(matches!(
                    key.as_str(),
                    "id" | "report" | "digest" | "at" | "redacted_at"
                ) && field.is_string())
            });
            map.values_mut().for_each(strip_generated);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_generated),
        _ => {}
    }
}
