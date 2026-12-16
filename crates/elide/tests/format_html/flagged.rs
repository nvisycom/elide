//! Flagged HTML hidden content through the public facade: a `<meta>` field and
//! a comment under the dispositions, and the review edits, that decide its
//! fate.

use std::ops::Range;

use elide::codec::{Document, FormatRegistry};
use elide::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide::entity::{LabelCatalog, builtins};
use elide::modality::text::{Text, TextLocation};
use elide::recognition::Scope;
use elide::report::Report;
use elide::review::Review;
use elide::{Orchestrator, PartId};

/// A page analyzed, to be reviewed and redacted.
struct Run {
    orchestrator: Orchestrator,
    document: Document,
    report: Report,
}

impl Run {
    /// `raw` decoded under `policy` and analyzed under `scope`.
    async fn analyze(raw: &str, policy: HiddenContentPolicy, scope: Scope) -> Self {
        let registry = FormatRegistry::with_builtin();
        let orchestrator = Orchestrator::new()
            .with_scope(scope)
            .with_registry(registry.clone());
        let bytes = bytes::Bytes::from(raw.as_bytes().to_vec());
        let handle = registry
            .decode(bytes, "html", &policy)
            .await
            .expect("decode html");
        let mut document = handle;
        let report = orchestrator
            .analyze(&mut document)
            .await
            .expect("analyze")
            .report;
        Self {
            orchestrator,
            document,
            report,
        }
    }

    /// Suppress each entity of the page the `region` contains.
    fn spare(&mut self, region: Range<usize>) {
        let mut review = Review::new(&self.report);
        review
            .part::<Text>(&PartId::root())
            .expect("the page is text")
            .suppress_within(TextLocation::inline(region));
        self.orchestrator
            .review(&mut self.report, &review, "reviewer")
            .expect("a region suppression is accepted");
    }

    /// The page redacted and re-encoded.
    async fn redact(mut self) -> String {
        let _applied = self
            .orchestrator
            .anonymize_with(&mut self.document, self.report)
            .await
            .expect("anonymize");
        let out = self.document.encode().expect("encode").to_bytes();
        String::from_utf8(out.to_vec()).unwrap()
    }
}

/// `raw` decoded under `policy`, run under `scope`, re-encoded.
async fn redact(raw: &str, policy: HiddenContentPolicy, scope: Scope) -> String {
    Run::analyze(raw, policy, scope).await.redact().await
}

/// A scanned `<meta>` field is text recognizers read: a catalog that does not
/// declare its label does not erase it without a finding.
#[tokio::test]
async fn a_scan_keeps_a_meta_field_nothing_detects() {
    let raw =
        r#"<html><head><meta name="description" content="A page"></head><body>x</body></html>"#;
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Scan,
    );
    let scope =
        Scope::new().with_catalog(LabelCatalog::from_iter([builtins::EMAIL_ADDRESS.clone()]));
    let out = redact(raw, policy, scope).await;
    assert!(out.contains("A page"), "{out}");
}

/// A scanned `<meta>` field whose label the catalog declares is an entity of
/// its own, erased though no recognizer found anything in it.
#[tokio::test]
async fn a_scan_erases_a_meta_field_its_catalog_declares() {
    let raw =
        r#"<html><head><meta name="description" content="A page"></head><body>x</body></html>"#;
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Scan,
    );
    let scope = Scope::new().with_catalog(LabelCatalog::with_builtins());
    let out = redact(raw, policy, scope).await;
    assert!(!out.contains("A page"), "{out}");
    assert!(out.contains("<body>x</body>"), "{out}");
}

#[tokio::test]
async fn flagging_erases_a_meta_field_with_no_catalog() {
    let raw =
        r#"<html><head><meta name="description" content="A page"></head><body>x</body></html>"#;
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Flag,
    );
    let out = redact(raw, policy, Scope::new()).await;
    assert!(!out.contains("A page"), "{out}");
    assert!(out.contains("<body>x</body>"), "{out}");
}

/// Tags a browser reads as a rendering tag or an empty field, with a value it
/// ignores still in the document.
const REPEATED: [&str; 7] = [
    r#"<meta name="" name="viewport" content="Jane Roe">"#,
    r#"<meta name name="viewport" content="Jane Roe">"#,
    r#"<meta http-equiv="" http-equiv="content-type" content="Jane Roe">"#,
    r#"<meta name="author" content="Bob" content="Jane Roe">"#,
    r#"<meta name="author" content="" content="Jane Roe">"#,
    r#"<meta charset="utf-8" content="" content="Jane Roe">"#,
    r#"<meta name="viewport" name="author" content="Jane Roe">"#,
];

#[tokio::test]
async fn a_repeated_meta_attribute_hides_nothing() {
    let flag = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Flag,
    );
    for tag in REPEATED {
        let raw = format!("<html><head>{tag}</head><body>x</body></html>");
        for policy in [flag.clone(), HiddenContentPolicy::default()] {
            let out = redact(&raw, policy.clone(), Scope::new()).await;
            assert!(!out.contains("Jane Roe"), "{policy:?}: {out}");
        }
    }
}

#[tokio::test]
async fn every_repeated_content_of_a_field_is_erased() {
    let raw = r#"<html><head><meta name="author" content="Bob" content="Jane Roe"></head><body>x</body></html>"#;
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Flag,
    );
    let out = redact(raw, policy, Scope::new()).await;
    assert!(!out.contains("Bob"), "{out}");
    assert!(!out.contains("Jane Roe"), "{out}");
}

/// A comment redacted with the entities `range` contains in the decoded text
/// suppressed.
async fn comment_sparing(range: Range<usize>) -> String {
    let raw = "<!-- Acme call Jane --><p>x</p>";
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Comment,
            ContentKind::Revision,
            ContentKind::Annotation,
        ],
        ContentDisposition::Flag,
    );
    let mut run = Run::analyze(raw, policy, Scope::new()).await;
    run.spare(range);
    run.redact().await
}

#[tokio::test]
async fn a_region_inside_a_flagged_item_does_not_spare_it() {
    let out = comment_sparing(1..5).await;
    assert!(!out.contains("Jane"), "{out}");
}

#[tokio::test]
async fn a_region_holding_a_whole_flagged_item_spares_it() {
    let out = comment_sparing(0..16).await;
    assert!(out.contains("Acme call Jane"), "{out}");
}
