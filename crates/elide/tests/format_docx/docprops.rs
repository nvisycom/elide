//! End-to-end through the public facade: a DOCX's document properties
//! (`docProps/core.xml`) are detected and stripped alongside the body text,
//! driven by an `Orchestrator` a caller assembles from the re-exported
//! vocabulary.
//!
//! The `docx/body_header_hyperlink.docx` fixture carries
//! `lastModifiedBy = "Oleh Martsokha"` in its core properties. Under a
//! hidden-content policy that scans metadata, the property is a labelled segment
//! of a text stream, made an entity because the catalog declares its label,
//! and erased; the DOCX re-encode writes the cleared property part back into the
//! package, so the output no longer names the editor. Under the default
//! policy the property parts are removed whole at decode.

use elide::Orchestrator;
use elide::codec::FormatRegistry;
use elide::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide::detection::Analyzer;
use elide::entity::{LabelCatalog, builtins};
use elide::modality::text::Text;
use elide::recognition::Scope;
use elide::redaction::operators::Remove;
#[cfg(feature = "operator-datetime")]
use elide::redaction::operators::{DateGranularity, GeneralizeDate};
use elide::redaction::{Anonymizer, Rule};
use elide_office::test_util::{pack_parts, part_names, property_fields, read_part};

use super::FIXTURE;
use crate::support::orchestrator::{build_analyzer, build_anonymizer};

/// The last-modified-by author the fixture carries in its core properties.
const EDITOR: &str = "Oleh Martsokha";

fn has_editor(docx: &[u8]) -> bool {
    read_part(docx, "docProps/core.xml")
        .map(|core| {
            elide_office::test_util::property_fields(&core)
                .iter()
                .any(|(k, v)| k == "cp:lastModifiedBy" && v == EDITOR)
        })
        .unwrap_or(false)
}

#[tokio::test]
async fn docx_core_properties_are_redacted_through_the_facade() {
    let original = bytes::Bytes::from_static(FIXTURE.source);
    assert!(has_editor(&original), "fixture should name the editor");

    let registry = FormatRegistry::with_builtin();
    let policy =
        HiddenContentPolicy::default().with_kinds(ContentKind::METADATA, ContentDisposition::Scan);
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_registry(registry.clone())
        // Body text: an erase pipeline (any detected text redacts; not the focus).
        .with_modality::<Text>(
            Analyzer::new(),
            Anonymizer::new().with(Rule::fallback(Remove)),
        );

    let handle = registry
        .decode(original.clone(), "docx", &policy)
        .await
        .expect("decode docx");
    let mut document = handle;

    let analyzed = orchestrator.analyze(&mut document).await.expect("analyze");
    // The property parts are analyzed, but nothing enriches text here, so they
    // leave no artifact behind.
    assert!(
        analyzed.artifacts.is_empty(),
        "metadata parts carry no artifact"
    );
    let _applied = orchestrator
        .anonymize_with(&mut document, analyzed.report)
        .await
        .expect("anonymize");

    let out = document.encode().expect("encode").to_bytes();
    assert!(!has_editor(&out), "editor survived the docProps strip");

    // The output must still be a valid DOCX package whose other parts survive:
    // the docProps edit must not corrupt the archive or drop the body.
    assert!(
        read_part(&out, "word/document.xml").is_some(),
        "body part missing after docProps strip"
    );
    // The part itself survives, but a property no field surfaces (the
    // revision count) is stripped at decode: nothing could have detected what
    // it holds.
    let core = read_part(&out, "docProps/core.xml").expect("core.xml survives");
    assert!(
        !std::str::from_utf8(&core).unwrap().contains("revision>"),
        "an unsurfaced core property shipped"
    );
}

#[tokio::test]
async fn docx_core_properties_are_removed_by_default() {
    let registry = FormatRegistry::with_builtin();
    let document = registry
        .decode(
            bytes::Bytes::from_static(FIXTURE.source),
            "docx",
            &HiddenContentPolicy::default(),
        )
        .await
        .expect("decode docx");
    let out = document.encode().expect("encode").to_bytes();
    assert!(
        read_part(&out, "docProps/core.xml").is_none(),
        "core.xml survived"
    );
    assert!(
        read_part(&out, "word/document.xml").is_some(),
        "body part missing"
    );
}

/// The fixture with a free-text description, a list of its parts' titles, and
/// custom properties: one text, one a number.
fn with_free_text_properties() -> bytes::Bytes {
    let edit = |name: &str, bytes: Vec<u8>| -> Vec<u8> {
        let text = String::from_utf8(bytes).expect("utf-8 part");
        let text = match name {
            "docProps/core.xml" => text.replace(
                "<dc:description></dc:description>",
                "<dc:description>Ask bob@example.com for the figures</dc:description>",
            ),
            "[Content_Types].xml" => text.replace(
                "</Types>",
                r#"<Override PartName="/docProps/custom.xml" ContentType="application/vnd.openxmlformats-officedocument.custom-properties+xml"/></Types>"#,
            ),
            "_rels/.rels" => text.replace(
                "</Relationships>",
                r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties" Target="docProps/custom.xml"/></Relationships>"#,
            ),
            _ => return text.into_bytes(),
        };
        text.into_bytes()
    };
    let mut parts: Vec<(String, Vec<u8>)> = part_names(FIXTURE.source)
        .into_iter()
        .map(|name| {
            let bytes = read_part(FIXTURE.source, &name).expect("part");
            let bytes = edit(&name, bytes);
            (name, bytes)
        })
        .collect();
    parts.push((
        "docProps/custom.xml".to_owned(),
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Reviewer"><vt:lpwstr>carol@example.com</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Budget"><vt:i4>42</vt:i4></property></Properties>"#
            .to_vec(),
    ));
    let parts: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    bytes::Bytes::from(pack_parts(&parts))
}

/// The `(key, value)` fields of the property part `name` in `docx`.
fn fields(docx: &[u8], name: &str) -> Vec<(String, String)> {
    read_part(docx, name)
        .map(|xml| property_fields(&xml))
        .unwrap_or_default()
}

/// A recognizer reads property values: what it finds in a description or a
/// custom property is redacted and the rest ships, while a field it finds
/// nothing in, and whose label the catalog does not declare, is kept.
#[tokio::test]
async fn findings_inside_property_values_are_redacted_alone() {
    let registry = FormatRegistry::with_builtin();
    let catalog = LabelCatalog::from_iter([builtins::EMAIL_ADDRESS.clone()]);
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(catalog))
        .with_registry(registry.clone())
        .with_modality::<Text>(
            build_analyzer::<Text>().expect("analyzer"),
            build_anonymizer::<Text>(),
        );
    let policy =
        HiddenContentPolicy::default().with_kinds(ContentKind::METADATA, ContentDisposition::Scan);
    let handle = registry
        .decode(with_free_text_properties(), "docx", &policy)
        .await
        .expect("decode docx");
    let mut document = handle;
    let _applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    let out = document.encode().expect("encode").to_bytes();

    let core = fields(&out, "docProps/core.xml");
    assert!(
        core.contains(&(
            "dc:description".to_owned(),
            "Ask [email_address] for the figures".to_owned()
        )),
        "{core:?}"
    );
    assert!(core.contains(&("cp:lastModifiedBy".to_owned(), EDITOR.to_owned())));
    assert_eq!(
        fields(&out, "docProps/custom.xml"),
        [
            ("property/0/name".to_owned(), "Reviewer".to_owned()),
            ("property/0".to_owned(), "[email_address]".to_owned()),
            ("property/1/name".to_owned(), "Budget".to_owned()),
            ("property/1".to_owned(), "42".to_owned()),
        ]
    );
}

/// Under the default policy a custom property part is removed like the rest.
#[tokio::test]
async fn custom_properties_are_removed_by_default() {
    let registry = FormatRegistry::with_builtin();
    let document = registry
        .decode(
            with_free_text_properties(),
            "docx",
            &HiddenContentPolicy::default(),
        )
        .await
        .expect("decode docx");
    let out = document.encode().expect("encode").to_bytes();
    assert!(read_part(&out, "docProps/custom.xml").is_none());
}

/// A timestamp property is generalized in its own syntax: W3CDTF holds a year
/// alone, so `created` and `modified` keep theirs.
#[cfg(feature = "operator-datetime")]
#[tokio::test]
async fn a_timestamp_property_is_generalized_in_its_own_syntax() {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_registry(registry.clone())
        .with_anonymizer::<Text>(Anonymizer::new().with(Rule::label(
            builtins::DATE_TIME.to_ref(),
            GeneralizeDate::new(DateGranularity::Year),
        )));
    let policy =
        HiddenContentPolicy::default().with_kind(ContentKind::Properties, ContentDisposition::Scan);
    let mut document = registry
        .decode(bytes::Bytes::from_static(FIXTURE.source), "docx", &policy)
        .await
        .expect("decode docx");
    let _applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    let out = document.encode().expect("encode").to_bytes();

    let core = fields(&out, "docProps/core.xml");
    assert!(
        core.contains(&("dcterms:created".to_owned(), "2021".to_owned())),
        "{core:?}"
    );
    assert!(
        core.contains(&("dcterms:modified".to_owned(), "2026".to_owned())),
        "{core:?}"
    );
}
