//! End-to-end through the public facade: a DOCX's collaboration content (a
//! comment, its author, a tracked deletion) under each disposition.
//!
//! With no recognizer registered and no catalog, nothing in the text is
//! detected, so what is redacted is exactly what the hidden-content policy
//! flags: under `Flag` every comment, author, and deleted passage, erased with
//! no anonymizer rule needed, and under `Scan` nothing.

use elide::Orchestrator;
use elide::codec::FormatRegistry;
use elide::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide::detection::Analyzer;
use elide::entity::builtins;
use elide::modality::text::Text;
use elide::redaction::operators::Keep;
use elide::redaction::{Anonymizer, Rule};
use elide_office::test_util::{docx_with_comment, read_text_part};

/// Decode the fixture with its collaboration content under `collaboration`,
/// redact it with `anonymizer`, and return the encoded package.
async fn encoded(collaboration: ContentDisposition, anonymizer: Anonymizer<Text>) -> Vec<u8> {
    let registry = FormatRegistry::with_builtin();
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Comment,
            ContentKind::Revision,
            ContentKind::Annotation,
        ],
        collaboration,
    );
    let orchestrator = Orchestrator::new()
        .with_registry(registry.clone())
        .with_modality::<Text>(Analyzer::new(), anonymizer);
    let mut document = registry
        .decode(docx_with_comment(), "docx", &policy)
        .await
        .expect("decode docx");
    let _applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    document.encode().expect("encode").to_bytes().to_vec()
}

/// The body and comments parts of the fixture redacted under `collaboration`
/// with `anonymizer`.
async fn redact(
    collaboration: ContentDisposition,
    anonymizer: Anonymizer<Text>,
) -> (String, String) {
    let out = encoded(collaboration, anonymizer).await;
    (
        read_text_part(&out, "word/document.xml"),
        read_text_part(&out, "word/comments.xml"),
    )
}

#[tokio::test]
async fn flagging_redacts_every_comment_author_and_deletion() {
    let (body, comments) = redact(ContentDisposition::Flag, Anonymizer::new()).await;
    for flagged in ["Check with legal", "John Doe", "\"JD\""] {
        assert!(!comments.contains(flagged), "{flagged} in {comments}");
    }
    for flagged in ["thirty", "Jane Roe"] {
        assert!(!body.contains(flagged), "{flagged} in {body}");
    }
    for visible in ["Payment due in ", "sixty", " days."] {
        assert!(body.contains(visible), "{visible} missing from {body}");
    }
}

#[tokio::test]
async fn a_scan_with_no_catalog_flags_nothing() {
    let (body, comments) = redact(ContentDisposition::Scan, Anonymizer::new()).await;
    for kept in ["Check with legal", "John Doe"] {
        assert!(comments.contains(kept), "{kept} missing from {comments}");
    }
    for kept in ["thirty", "Jane Roe"] {
        assert!(body.contains(kept), "{kept} missing from {body}");
    }
}

#[tokio::test]
async fn a_rule_keeping_a_flagged_label_wins() {
    let keep_comments =
        Anonymizer::new().with(Rule::label(builtins::COMMUNICATIONS_CONTENT.to_ref(), Keep));
    let (body, comments) = redact(ContentDisposition::Flag, keep_comments).await;
    assert!(comments.contains("Check with legal"), "{comments}");
    assert!(!comments.contains("John Doe"), "{comments}");
    assert!(!body.contains("Jane Roe"), "{body}");
}

#[tokio::test]
async fn xml_comments_go_under_every_disposition() {
    for disposition in [
        ContentDisposition::Strip,
        ContentDisposition::Scan,
        ContentDisposition::Flag,
    ] {
        let out = encoded(disposition, Anonymizer::new()).await;
        for name in ["word/document.xml", "word/styles.xml"] {
            let text = read_text_part(&out, name);
            assert!(!text.contains("private note"), "{disposition:?}: {text}");
        }
    }
}

/// Flagged content is erased with no pipeline registered at all: the built-in
/// text pipeline covers it.
#[tokio::test]
async fn a_plain_orchestrator_still_erases_what_is_flagged() {
    let registry = FormatRegistry::with_builtin();
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Comment,
            ContentKind::Revision,
            ContentKind::Annotation,
        ],
        ContentDisposition::Flag,
    );
    let orchestrator = Orchestrator::new().with_registry(registry.clone());
    let mut document = registry
        .decode(docx_with_comment(), "docx", &policy)
        .await
        .expect("decode docx");
    let _applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    let out = document.encode().expect("encode").to_bytes();
    let body = read_text_part(&out, "word/document.xml");
    assert!(
        !body.contains("thirty") && !body.contains("Jane Roe"),
        "{body}"
    );
    assert!(body.contains("sixty"), "{body}");
    let comments = read_text_part(&out, "word/comments.xml");
    assert!(!comments.contains("Check with legal"), "{comments}");
}

/// The applied report counts the comments stripped, by the part they were
/// stripped from, though that part is gone from the output.
#[tokio::test]
async fn the_applied_report_counts_the_comments_stripped() {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = Orchestrator::new()
        .with_registry(registry.clone())
        .with_modality::<Text>(Analyzer::new(), Anonymizer::new());
    let mut document = registry
        .decode(docx_with_comment(), "docx", &HiddenContentPolicy::default())
        .await
        .expect("decode docx");
    let applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");

    let parts: Vec<String> = applied
        .parts()
        .stripped()
        .map(|item| item.part.to_string())
        .collect();
    assert!(
        parts.iter().any(|part| part == "word/comments.xml"),
        "{parts:?}"
    );
    let reported: usize = applied
        .parts()
        .stripped()
        .filter(|item| item.kind == ContentKind::Comment)
        .map(|item| item.count)
        .sum();

    assert!(reported > 0, "no comment was counted as stripped");
}
