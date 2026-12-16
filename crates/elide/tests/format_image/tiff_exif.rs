//! End-to-end through the **public facade API**: a TIFF's EXIF metadata is
//! detected and stripped alongside its pixels, driven by an `Orchestrator` a
//! caller assembles from the re-exported vocabulary.
//!
//! The TIFF counterpart of [`jpeg_exif`]: TIFF stores EXIF as the file's own
//! IFD (not an embedded segment), so this exercises the EXIF-as-IFD transfer
//! path where the metadata is transplanted onto the freshly-encoded container.
//! The fixture and its assertions come from `elide_image::test_util`, so this
//! test needs no image/EXIF crate of its own.
//!
//! [`jpeg_exif`]: super::jpeg_exif

use elide::Orchestrator;
use elide::codec::FormatRegistry;
use elide::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide::detection::Analyzer;
use elide::entity::LabelCatalog;
use elide::modality::image::Image;
use elide::recognition::Scope;
use elide::redaction::operators::Cover;
use elide::redaction::{Anonymizer, Rule};
use elide_image::test_util::{has_gps_tiff, is_valid_image, tiff_with_gps};

#[tokio::test]
async fn tiff_gps_is_stripped_through_the_facade() {
    let original = tiff_with_gps();
    assert!(has_gps_tiff(&original), "fixture should carry GPS");

    let registry = FormatRegistry::with_builtin();
    let policy = HiddenContentPolicy::default().with_kinds(
        [
            ContentKind::Properties,
            ContentKind::CustomData,
            ContentKind::Transport,
        ],
        ContentDisposition::Scan,
    );
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_registry(registry.clone())
        .with_modality::<Image>(
            Analyzer::new(),
            Anonymizer::new().with(Rule::fallback(Cover::default())),
        );

    let handle = registry
        .decode(original.clone(), "tiff", &policy)
        .await
        .expect("decode tiff");
    let mut document = handle;

    let analyzed = orchestrator.analyze(&mut document).await.expect("analyze");
    let _applied = orchestrator
        .anonymize_with(&mut document, analyzed.report)
        .await
        .expect("anonymize");

    let out = document.encode().expect("encode").to_bytes();
    assert!(
        !has_gps_tiff(&out),
        "GPS survived the facade end-to-end strip"
    );
    assert!(is_valid_image(&out), "output not a valid image");
}
