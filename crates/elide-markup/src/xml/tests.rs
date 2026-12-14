use elide_core::content::{ContentClass, HiddenContentPolicy};
use elide_core::entity::builtins;
use elide_core::modality::text::TextReplacement;

use super::{Xml, format};
use crate::engine::test_util::{
    Doc, assert_classes, body, check, chunk_where, encoded, hint_texts, load_keeping, load_with,
    rebuild, rebuilt, remove, replace, strip, stripped, surfaced, values,
};

#[test]
fn drops_instructions_doctype_and_includes() {
    let raw = r#"<?xml version="1.0"?><?xml-stylesheet href="https://t/s.xsl"?><?app data?><!DOCTYPE doc><doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="https://t/part.xml"><xi:fallback>f</xi:fallback></xi:include><p>a</p></doc>"#;
    let sanitized = rebuild::<Xml>(raw, &strip()).expect("sanitize");
    assert_eq!(
        sanitized.text,
        r#"<?xml version="1.0"?><doc xmlns:xi="http://www.w3.org/2001/XInclude"><p>a</p></doc>"#
    );
    assert_eq!(
        stripped(&sanitized.stripped),
        [(ContentClass::Link, 2), (ContentClass::ApplicationData, 2)]
    );
    let external = r#"<!DOCTYPE doc SYSTEM "https://t/doc.dtd"><doc/>"#;
    assert!(rebuild::<Xml>(external, &strip()).is_err());
}

/// A style sheet instruction is one whose target is `xml-stylesheet`, not one
/// whose target only starts with it.
#[test]
fn a_style_sheet_instruction_is_named_by_its_whole_target() {
    let raw = r#"<?xml-stylesheetX href="https://t/s.xsl"?><doc/>"#;
    let sanitized = rebuild::<Xml>(raw, &strip()).expect("sanitize");
    assert_eq!(
        stripped(&sanitized.stripped),
        [(ContentClass::ApplicationData, 1)]
    );
}

#[test]
fn keeps_its_elements_as_parsed() {
    let raw = r#"<doc onload="x"><!-- note --><script>kept</script><![CDATA[a<b]]></doc>"#;
    assert_eq!(
        rebuilt::<Xml>(raw, &strip()),
        r#"<doc onload="x"><script>kept</script><![CDATA[a<b]]></doc>"#
    );
}

#[test]
fn a_document_type_declaring_entities_is_refused() {
    let raw = r#"<!DOCTYPE d [<!ENTITY who "Jane Roe">]><d>&who;</d>"#;
    assert!(rebuild::<Xml>(raw, &strip()).is_err());
}

#[test]
fn check_refuses_what_a_rebuild_would_change() {
    assert!(check::<Xml>("<r>clean</r>", &strip()).is_ok());
    assert!(check::<Xml>("<r>a<!-- x --></r>", &strip()).is_err());
}

/// A removal never joins text into a `]]>`, which XML forbids in text.
#[test]
fn text_stays_well_formed_across_a_removal() {
    let raw = "<doc>]]<!-- c -->></doc>";
    assert_eq!(rebuilt::<Xml>(raw, &strip()), "<doc>]]&gt;</doc>");
}

#[test]
fn an_xinclude_namespace_spelled_with_references_is_still_caught() {
    let raw = r#"<doc xmlns:xi="&#x68;ttp://www.w3.org/2001/XInclude"><xi:include href="secret.xml"/><p>x</p></doc>"#;
    assert_eq!(
        rebuilt::<Xml>(raw, &strip()),
        r#"<doc xmlns:xi="&#x68;ttp://www.w3.org/2001/XInclude"><p>x</p></doc>"#
    );
}

#[test]
fn an_xinclude_root_is_refused() {
    let raw = r#"<xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="secret.xml"/>"#;
    assert!(rebuild::<Xml>(raw, &strip()).is_err());
}

/// Text the rebuild writes in place of source bytes maps onto them, both ways:
/// the `&gt;` for a `>` a removal would join to `]]`.
#[test]
fn rewritten_text_maps_onto_the_bytes_it_stands_for() {
    let raw = "<doc>]]<!-- c -->></doc>";
    let rebuilt = rebuild::<Xml>(raw, &strip()).expect("sanitize");
    let offsets = rebuilt.offsets();
    let at = rebuilt.text.find("&gt;").unwrap();
    assert_eq!(offsets.raw_ranges(at..at + 4), vec![17..18]);
    assert_eq!(offsets.decoded_ranges(17..18), vec![at..at + 4]);
}

#[test]
fn a_leading_bom_does_not_shift_extracted_text() {
    // quick-xml reports positions past a leading BOM; the extractor must add
    // it back so the streamed text is exact (not shifted into garbage) and a
    // recognizer can match it.
    let raw = "\u{feff}<?xml version=\"1.0\"?><r>alice@example.com</r>";
    let vs = values(&Doc::new::<Xml>(raw));
    assert!(
        vs.iter().any(|v| v == "alice@example.com"),
        "BOM shifted the extracted text: {vs:?}"
    );
}

#[test]
fn stream_yields_text_comment_cdata_and_attributes() {
    // The four redactable item kinds read from one document: element text, an
    // attribute value, a comment body, and a CDATA payload.
    let raw = r#"<root id="A1"><name>Alice</name><!-- c --><data><![CDATA[secret]]></data></root>"#;
    let doc = Doc::new::<Xml>(raw);
    assert_eq!(values(&doc), ["A1", "Alice", " c ", "secret"]);
    // The attribute is hinted by its name, placed in the source.
    let attribute = chunk_where(&doc, |text| text == "A1");
    assert_eq!(hint_texts(&attribute), ["id"]);
    let refs = attribute.hints[0].hint.location.source_refs();
    assert_eq!(&raw[refs[0].range.clone()], "id");
}

#[test]
fn reads_each_text_node_as_its_own_passage() {
    let doc = Doc::new::<Xml>("<name><first>Jane</first><last>Roe</last></name>");
    assert_eq!(values(&doc), ["Jane", "Roe"]);
}

#[test]
fn round_trips_verbatim_across_tricky_inputs() {
    for raw in [
        "<?xml version=\"1.0\"?>\n<root attr=\"x\">\n  <name>Alice</name>\n  <!-- note -->\n</root>\n",
        "\u{FEFF}<?xml version=\"1.0\"?><r>x</r>",
        "  <r>x</r>",
        "<r>café résumé</r>",
        "<r>a&amp;b</r>",
        "<r><![CDATA[üñ]]></r>",
    ] {
        let doc = Doc::new::<Xml>(raw);
        assert_eq!(doc.encoded(), raw, "round-trip changed: {raw:?}");
    }
}

#[tokio::test]
async fn redact_cdata_body() {
    let mut doc = Doc::new::<Xml>("<doc><![CDATA[alice@example.com]]></doc>");
    let email = TextReplacement::replaced("[EMAIL]");
    replace(&mut doc, "alice@example.com", email).await;
    assert_eq!(doc.encoded(), "<doc><![CDATA[[EMAIL]]]></doc>");
}

const RAW: &str = "<r><!-- ask Jane --><n>Roe</n></r>";

#[tokio::test]
async fn a_comment_goes_and_is_recorded_unless_kept() {
    let doc = load_with(&format(), RAW, HiddenContentPolicy::default()).await;
    assert_eq!(stripped(doc.stripped()), [(ContentClass::Comment, 1)]);
    assert_eq!(encoded(&doc), "<r><n>Roe</n></r>");
}

#[tokio::test]
async fn a_kept_comment_is_a_comment_segment_and_goes_whole() {
    let mut doc = load_keeping(&format(), RAW, ContentClass::Comment).await;
    assert!(!doc.changed_at_decode());
    assert_classes(
        &mut doc,
        &[(" ask Jane ", Some(ContentClass::Comment)), ("Roe", None)],
    );
    let comment = chunk_where(&body(&mut doc), |text| text == " ask Jane ");
    assert_eq!(
        comment.label,
        Some(builtins::COMMUNICATIONS_CONTENT.to_ref())
    );
    remove(&mut body(&mut doc), " ask Jane ").await;
    assert_eq!(encoded(&doc), "<r><n>Roe</n></r>");
}

#[tokio::test]
async fn surfaces_its_body_and_comments() {
    assert_eq!(
        format().surfaces(),
        [ContentClass::Body, ContentClass::Comment]
    );
    assert_eq!(surfaced(&format(), RAW).await, format().surfaces());
}
