//! The HTML format: what a document decodes as, and how a redaction is
//! written back.

use elide_codec::conformance::segment_ids;
use elide_codec::content::ContentData;
use elide_codec::{Document, TypedStream};
use elide_core::ErrorKind;
use elide_core::content::{ContentClass, HiddenContentPolicy};
use elide_core::entity::{LabelRef, builtins};
use elide_core::modality::ChunkReader;
use elide_core::modality::text::{Text, TextReplacement};
use elide_core::primitive::Color;

use super::super::{Html, format};
use super::{keep_comments, keep_undisplayed, rebuilt};
use crate::engine::Dialect;
use crate::engine::test_util::{
    assert_classes, body, check, chunk_where, encoded, hint_texts, load_keeping, load_with,
    rebuilt as rebuilt_under, remove, replace, stripped, surfaced, values,
};

/// The property stream of a decoded HTML document, as `Text`.
fn properties(doc: &mut Document) -> TypedStream<'_, Text> {
    doc.stream_mut::<Text>("properties")
        .expect("a text property stream")
}

/// `raw` decoded under the default policy.
async fn load(raw: &str) -> Document {
    load_with(&format(), raw, HiddenContentPolicy::default()).await
}

/// The body chunk of `doc` reading `text`.
fn chunk(doc: &mut Document, text: &str) -> elide_core::modality::Chunk<Text> {
    chunk_where(&body(doc), |read| read == text)
}

#[tokio::test]
async fn text_does_not_read_across_document_structure_or_form_controls() {
    let raw = concat!(
        "<html><head><title>Jane</title></head><body>Roe ",
        "<select><option>4111</option><option>1111</option></select></body></html>",
    );
    let mut doc = load(raw).await;
    assert_eq!(values(&body(&mut doc)), ["Jane", "Roe ", "4111", "1111"]);
}

#[tokio::test]
async fn html_named_references_read_decoded() {
    let raw = "<p>Jane&nbsp;Roe &amp; jane&#46;roe&#64;example.com</p>";
    let mut doc = load(raw).await;
    assert_eq!(
        values(&body(&mut doc)),
        ["Jane\u{a0}Roe & jane.roe@example.com"]
    );
    // Written canonical: a reference only where text needs one.
    assert_eq!(
        encoded(&doc),
        "<p>Jane&nbsp;Roe &amp; jane.roe@example.com</p>"
    );
}

#[tokio::test]
async fn an_unquoted_attribute_value_is_read_and_redacted() {
    let raw = "<p><input value=jane@example.com disabled><a title=Jane/onclick=x>t</a></p>";
    let mut doc = load(raw).await;
    let vs = values(&body(&mut doc));
    assert!(vs.iter().any(|v| v == "jane@example.com"), "{vs:?}");
    replace(
        &mut body(&mut doc),
        "jane@example.com",
        TextReplacement::replaced("[EMAIL]"),
    )
    .await;
    assert!(encoded(&doc).contains(r#"<input value="[EMAIL]" disabled="">"#));
}

#[tokio::test]
async fn encode_unchanged_round_trips() {
    let raw = "<html><head></head><body><p>Hello</p></body></html>";
    let doc = load(raw).await;
    assert_eq!(encoded(&doc), raw);
}

#[tokio::test]
async fn stream_yields_text_attribute_and_a_redacted_comment() {
    let raw = r#"<html><body><!-- secret 1 --><img alt="hello" title="alt"></body></html>"#;
    let mut doc = load_keeping(&format(), raw, ContentClass::Comment).await;
    let vs = values(&body(&mut doc));
    assert!(vs.iter().any(|v| v == " secret 1 "), "comment: {vs:?}");
    assert!(vs.iter().any(|v| v == "hello"), "alt: {vs:?}");
    assert!(vs.iter().any(|v| v == "alt"), "title: {vs:?}");
}

/// A comment in a document whose charset lacks what a redaction writes
/// keeps the document in its charset: a cover's mark is drawn, and other
/// text is refused rather than written under a declaration it disagrees
/// with.
#[tokio::test]
async fn a_redacted_comment_keeps_the_declared_charset() {
    let raw: &[u8] = b"<meta charset=\"windows-1252\"><!-- ask J\xF6rg --><p>caf\xE9</p>";
    let content = || ContentData::from(raw).with_content_type("text/html; charset=windows-1252");
    let policy = &HiddenContentPolicy::scanning([ContentClass::Comment]);
    let redacted = |replacement| async move {
        let mut doc = format().decode(content(), policy).await.unwrap();
        replace(&mut body(&mut doc), " ask Jörg ", replacement).await;
        doc.encode()
    };

    let out = redacted(TextReplacement::covered(Color::BLACK))
        .await
        .unwrap();
    assert_eq!(out.content_type(), Some("text/html; charset=windows-1252"));
    assert_eq!(
        out.as_bytes(),
        b"<meta charset=\"windows-1252\"><!--##########--><p>caf\xE9</p>"
    );
    let error = redacted(TextReplacement::replaced(" ask 日本 "))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction);
}

#[tokio::test]
async fn a_comment_goes_and_is_recorded_unless_kept() {
    let raw = "<html><body><!-- ask Jane --><p>Hi</p></body></html>";
    let doc = load(raw).await;
    assert_eq!(stripped(doc.stripped()), [(ContentClass::Comment, 1)]);
    assert_eq!(encoded(&doc), "<html><body><p>Hi</p></body></html>");
}

#[tokio::test]
async fn a_kept_comment_is_a_labelled_comment_segment_and_visible_text_is_not() {
    let raw = "<html><body><!-- ask Jane --><p>Hi</p></body></html>";
    let mut doc = load_keeping(&format(), raw, ContentClass::Comment).await;
    let chunks = body(&mut doc).chunks().unwrap();
    let comment = chunks
        .iter()
        .find(|chunk| chunk.data.as_str() == " ask Jane ")
        .expect("the comment");
    assert_eq!(comment.class, Some(ContentClass::Comment));
    assert_eq!(
        comment.label,
        Some(builtins::COMMUNICATIONS_CONTENT.to_ref())
    );
    let text = chunks
        .iter()
        .find(|chunk| chunk.data.as_str() == "Hi")
        .expect("the text");
    assert_eq!((text.class, text.label.clone()), (None, None));
}

/// A comment redacted whole goes with its delimiters, and the output is
/// what a rebuild under the default policy writes.
#[tokio::test]
async fn a_comment_removed_whole_goes_whole() {
    let raw = "<html><body><!-- ask Jane --><p>Hi</p></body></html>";
    let mut doc = load_keeping(&format(), raw, ContentClass::Comment).await;
    remove(&mut body(&mut doc), " ask Jane ").await;
    let out = encoded(&doc);
    assert_eq!(out, "<html><body><p>Hi</p></body></html>");
    let again = load(&out).await;
    assert!(!again.changed_at_decode());
}

/// Text is written escaped, so a comment between the halves of what would
/// read as one reference goes whole.
#[tokio::test]
async fn a_comment_between_the_halves_of_a_reference_goes_whole() {
    let raw = "<p>a&amp<!-- x -->;b</p>";
    let mut doc = load_keeping(&format(), raw, ContentClass::Comment).await;
    remove(&mut body(&mut doc), " x ").await;
    assert_eq!(encoded(&doc), "<p>a&amp;;b</p>");
    let raw = "<p>a&<!--x--><!--y-->amp;b</p>";
    let mut doc = load_keeping(&format(), raw, ContentClass::Comment).await;
    remove(&mut body(&mut doc), "x").await;
    remove(&mut body(&mut doc), "y").await;
    assert_eq!(encoded(&doc), "<p>a&amp;amp;b</p>");
}

/// A comment read empty is no redaction: it stays.
#[tokio::test]
async fn an_empty_comment_round_trips() {
    let raw = "<p>a<!---->b</p>";
    let doc = load_keeping(&format(), raw, ContentClass::Comment).await;
    assert_eq!(encoded(&doc), raw);
}

#[tokio::test]
async fn meta_fields_go_and_are_recorded_unless_kept() {
    let raw = r#"<html><head><meta charset="utf-8"><meta name="author" content="Jane Roe"></head><body><p>Hi</p></body></html>"#;
    let mut doc = load(raw).await;
    assert_eq!(stripped(doc.stripped()), [(ContentClass::Properties, 1)]);
    assert!(doc.stream_mut::<Text>("properties").is_none());
    assert_eq!(
        encoded(&doc),
        r#"<html><head><meta charset="utf-8"></head><body><p>Hi</p></body></html>"#
    );
}

#[tokio::test]
async fn kept_meta_fields_are_a_property_stream_and_the_viewport_is_not() {
    let raw = r#"<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><meta name="Author" content="Jane Roe"><meta name="theme-color" content="red"><meta name="keywords" content="a"><meta name="keywords" content="b"></head><body><p>Hi</p></body></html>"#;
    let mut doc = load_keeping(&format(), raw, ContentClass::Properties).await;
    assert!(stripped(doc.stripped()).is_empty());
    let stream = properties(&mut doc);
    assert_eq!(stream.class(), ContentClass::Properties);
    let fields: Vec<_> = stream
        .chunks()
        .unwrap()
        .into_iter()
        .map(|chunk| {
            (
                chunk.id.as_deref().map(str::to_owned),
                chunk.data.as_str().to_owned(),
                chunk.label,
                chunk.class,
            )
        })
        .collect();
    let field = |id: &str, value: &str, label: LabelRef| {
        (Some(id.to_owned()), value.to_owned(), Some(label), None)
    };
    assert_eq!(
        fields,
        [
            field("author", "Jane Roe", builtins::PERSON_NAME.to_ref()),
            field("theme-color", "red", builtins::UNRESOLVED.to_ref()),
            field("keywords", "a", builtins::COMMUNICATIONS_CONTENT.to_ref()),
            field("keywords#2", "b", builtins::COMMUNICATIONS_CONTENT.to_ref()),
        ]
    );
    // The viewport's content is the body's.
    assert!(
        values(&body(&mut doc))
            .iter()
            .any(|v| v == "width=device-width")
    );
    assert_eq!(encoded(&doc), raw);
}

/// A field named like a repeated name's number takes it, and the repeat
/// is numbered past it, so no two fields share an id, on any decode.
#[tokio::test]
async fn a_repeated_meta_name_is_numbered_past_a_field_named_so() {
    let raw = concat!(
        r#"<head><meta name="keywords" content="a"><meta name="keywords#2" content="b">"#,
        r#"<meta name="keywords" content="c"></head>"#,
    );
    let mut doc = load_keeping(&format(), raw, ContentClass::Properties).await;
    let ids = |doc: &mut Document| -> Vec<String> {
        properties(doc)
            .chunks()
            .unwrap()
            .into_iter()
            .filter_map(|chunk| chunk.id.as_deref().map(str::to_owned))
            .collect()
    };
    assert_eq!(ids(&mut doc), ["keywords", "keywords#2", "keywords#3"]);
    let policy = HiddenContentPolicy::scanning([ContentClass::Properties]);
    segment_ids(&format(), ContentData::from_text(raw), &policy)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_meta_name_is_read_as_a_browser_reads_it() {
    let raw = r#"<html><head><meta name="view&#112;ort" content="width=device-width"><meta name="&#97;uthor" content="Jane Roe"></head><body><p>Hi</p></body></html>"#;
    let mut doc = load_keeping(&format(), raw, ContentClass::Properties).await;
    let chunks = properties(&mut doc).chunks().unwrap();
    assert_eq!(chunks.len(), 1, "{chunks:?}");
    assert_eq!(chunks[0].id.as_deref(), Some("author"));
    assert_eq!(chunks[0].label, Some(builtins::PERSON_NAME.to_ref()));
    assert_eq!(chunks[0].data.as_str(), "Jane Roe");
}

/// A field redacted whole takes its `<meta>` tag with it; a field
/// rewritten keeps its tag, and its id on the next decode.
#[tokio::test]
async fn a_property_removed_whole_takes_its_tag() {
    let raw = r#"<head><meta name="author" content="Jane Roe"><meta name="description" content="Plan"></head>"#;
    let mut doc = load_keeping(&format(), raw, ContentClass::Properties).await;
    remove(&mut properties(&mut doc), "Jane Roe").await;
    let out = encoded(&doc);
    assert_eq!(
        out,
        r#"<head><meta name="description" content="Plan"></head>"#
    );
    let mut again = load_keeping(&format(), &out, ContentClass::Properties).await;
    let ids: Vec<_> = properties(&mut again)
        .chunks()
        .unwrap()
        .into_iter()
        .filter_map(|chunk| chunk.id)
        .collect();
    assert_eq!(ids, ["description"]);
}

#[tokio::test]
async fn alternative_text_and_form_values_are_segments_of_their_class() {
    let raw = concat!(
        r#"<p>Hi</p><img alt="Jane at the lake"><button aria-label="Close">x</button>"#,
        r#"<input value="jane@example.com"><textarea>Notes on Jane</textarea>"#,
        r#"<select><option value="1">Roe</option></select>"#,
    );
    let mut doc = load(raw).await;
    assert!(stripped(doc.stripped()).is_empty());
    let alt = Some(ContentClass::AltText);
    let field = Some(ContentClass::FormField);
    assert_classes(
        &mut doc,
        &[
            ("Hi", None),
            ("Jane at the lake", alt),
            ("Close", alt),
            ("x", None),
            ("jane@example.com", field),
            ("Notes on Jane", field),
            ("1", field),
            ("Roe", field),
        ],
    );
}

/// A void element encloses nothing: the text after one is its parent's.
#[tokio::test]
async fn text_after_a_void_form_control_is_the_body() {
    let raw = r#"<p><input value="x"> Call Jane Roe</p>"#;
    let mut doc = load(raw).await;
    assert_classes(
        &mut doc,
        &[
            ("x", Some(ContentClass::FormField)),
            (" Call Jane Roe", None),
        ],
    );
}

/// The `value` of a button input is the label it shows, the body.
#[tokio::test]
async fn a_button_input_value_is_the_body() {
    let raw = concat!(
        r#"<input type="submit" value="Send"><input type="RESET" value="Clear">"#,
        r#"<input type="button" value="Go">"#,
        r#"<input type="text" value="Jane">"#,
    );
    let mut doc = load(raw).await;
    assert_classes(
        &mut doc,
        &[
            ("Send", None),
            ("Clear", None),
            ("Go", None),
            ("Jane", Some(ContentClass::FormField)),
        ],
    );
}

/// An input's `type` is the first written, as a browser reads it: a
/// repeat behind an empty one makes no button, and goes.
#[tokio::test]
async fn an_input_type_is_its_first() {
    let raw = r#"<input type type="submit" value="Jane">"#;
    let mut doc = load_keeping(&format(), raw, ContentClass::Undisplayed).await;
    assert_eq!(stripped(doc.stripped()), [(ContentClass::Undisplayed, 1)]);
    assert_classes(&mut doc, &[("Jane", Some(ContentClass::FormField))]);
    assert_eq!(encoded(&doc), r#"<input type="" value="Jane">"#);
}

/// What controls whether an input shows is no segment: editing a hidden
/// input's value writes it back, and its `type` stays.
#[tokio::test]
async fn a_hidden_input_value_is_edited_and_its_type_stays() {
    let raw = r#"<p>Hi</p><input type="hidden" value="4111 1111">"#;
    let mut doc = load_keeping(&format(), raw, ContentClass::Undisplayed).await;
    assert_classes(
        &mut doc,
        &[("Hi", None), ("4111 1111", Some(ContentClass::Undisplayed))],
    );
    replace(
        &mut body(&mut doc),
        "4111 1111",
        TextReplacement::replaced("[CARD]"),
    )
    .await;
    assert_eq!(
        encoded(&doc),
        r#"<p>Hi</p><input type="hidden" value="[CARD]">"#
    );
}

/// Whitespace is classed by where it is: a space shown after hidden text
/// reads on with the body, not the hidden passage.
#[tokio::test]
async fn whitespace_after_hidden_text_is_the_body() {
    let raw = "<p>Hi<span hidden>Jane</span> <b>Roe</b></p>";
    let mut doc = load_keeping(&format(), raw, ContentClass::Undisplayed).await;
    assert_classes(
        &mut doc,
        &[
            ("Hi", None),
            ("Jane", Some(ContentClass::Undisplayed)),
            (" Roe", None),
        ],
    );
}

#[tokio::test]
async fn undisplayed_content_goes_and_is_recorded_unless_kept() {
    let raw = r#"<p>Hi<span hidden>Jane</span></p><input type="hidden" value="4111"><p title="a" title="Roe">x</p>"#;
    let doc = load(raw).await;
    assert_eq!(stripped(doc.stripped()), [(ContentClass::Undisplayed, 3)]);
    assert_eq!(encoded(&doc), r#"<p>Hi</p><p title="a">x</p>"#);
}

#[tokio::test]
async fn kept_undisplayed_content_is_a_segment_of_its_class() {
    let raw = concat!(
        r#"<p>Hi <span hidden>Jane <b>Roe</b></span> there</p>"#,
        r#"<input type="hidden" value="4111"><p title="a" title="Roe">x</p>"#,
        r#"<template><p>Draft</p></template><dialog><p>closed</p></dialog>"#,
        r#"<svg><g display="none"><text>gone</text></g></svg><p>After</p>"#,
    );
    let mut doc = load_keeping(&format(), raw, ContentClass::Undisplayed).await;
    // A repeated attribute a browser ignores goes, whatever the policy.
    assert_eq!(stripped(doc.stripped()), [(ContentClass::Undisplayed, 1)]);
    let hidden = Some(ContentClass::Undisplayed);
    assert_classes(
        &mut doc,
        &[
            ("Hi ", None),
            ("Jane Roe", hidden),
            (" there", None),
            ("4111", hidden),
            ("a", None),
            ("x", None),
            ("Draft", hidden),
            ("closed", hidden),
            ("gone", hidden),
            ("After", None),
        ],
    );
    assert_eq!(
        encoded(&doc),
        concat!(
            r#"<p>Hi <span hidden>Jane <b>Roe</b></span> there</p>"#,
            r#"<input type="hidden" value="4111"><p title="a">x</p>"#,
            r#"<template><p>Draft</p></template><dialog><p>closed</p></dialog>"#,
            r#"<svg><g display="none"><text>gone</text></g></svg><p>After</p>"#,
        )
    );
}

/// A replacement is written escaped as the rebuild writes it, so the output
/// stays what a rebuild of it writes.
#[tokio::test]
async fn a_replacement_is_written_canonical() {
    let raw = r#"<p title="Jane">Jane Roe</p>"#;
    let mut doc = load(raw).await;
    let replacement = "O'Brien\u{a0}\"&\"<\r>";
    replace(
        &mut body(&mut doc),
        "Jane",
        TextReplacement::replaced(replacement),
    )
    .await;
    replace(
        &mut body(&mut doc),
        "Jane Roe",
        TextReplacement::replaced(replacement),
    )
    .await;
    assert_eq!(
        encoded(&doc),
        concat!(
            r#"<p title="O'Brien&nbsp;&quot;&amp;&quot;&lt;&#13;&gt;">"#,
            r#"O'Brien&nbsp;"&amp;"&lt;&#13;&gt;</p>"#,
        )
    );
}

#[tokio::test]
async fn attribute_redact_round_trips() {
    let raw = r#"<html><body><img alt="alice@example.com"></body></html>"#;
    let mut doc = load(raw).await;
    replace(
        &mut body(&mut doc),
        "alice@example.com",
        TextReplacement::replaced("[email]"),
    )
    .await;
    assert!(
        encoded(&doc).contains(r#"alt="[email]""#),
        "alt not rewritten: {}",
        encoded(&doc)
    );
}

#[tokio::test]
async fn hidden_content_is_removed_at_decode() {
    let raw = r#"<html><body><!-- ask Jane --><p onclick="x()">Hi</p><script>var a="alice@example.com";</script></body></html>"#;
    let mut doc = load(raw).await;
    assert!(doc.changed_at_decode());
    let vs = values(&body(&mut doc));
    assert!(
        !vs.iter()
            .any(|v| v.contains("alice@example.com") || v.contains("Jane")),
        "hidden content reached detection: {vs:?}"
    );
    assert_eq!(encoded(&doc), "<html><body><p>Hi</p></body></html>");
}

#[tokio::test]
async fn a_sibling_hint_links_passages_of_one_block() {
    // The <td> (in the real BLOCK_ELEMENTS) holds the label and, in a
    // nested <p>, the number: two passages its sibling hints link.
    let raw = "<table><tr><td>Card number<p>4111 1111 1111 1111</p></td></tr></table>";
    let mut doc = load(raw).await;
    let hints = hint_texts(&chunk(&mut doc, "4111 1111 1111 1111"));
    assert!(hints.iter().any(|hint| hint == "Card number"), "{hints:?}");
}

#[tokio::test]
async fn text_in_one_passage_gets_no_sibling_hint() {
    let raw = "<table><tr><td>Card <code>4111 1111 1111 1111</code> on file</td></tr></table>";
    let mut doc = load(raw).await;
    let hints = hint_texts(&chunk(&mut doc, "Card 4111 1111 1111 1111 on file"));
    assert!(!hints.iter().any(|hint| hint == "on file"), "{hints:?}");
}

/// Every class the format declares is one a document can show.
#[tokio::test]
async fn html_surfaces_what_it_declares() {
    let raw = concat!(
        r#"<head><meta name="author" content="Jane"></head><!-- note -->"#,
        r#"<p>Hi<span hidden>x</span></p><img alt="a"><input value="v">"#,
    );
    assert_eq!(surfaced(&format(), raw).await, format().surfaces());
}

/// A browser reads a processing instruction, and a CDATA section outside SVG
/// and MathML, as a comment: it is a comment, kept or not as comments are.
#[tokio::test]
async fn what_html_reads_as_a_comment_is_a_comment() {
    for (raw, kept) in [
        ("<p>a</p><![CDATA[Jane]]>", "<p>a</p><!--[CDATA[Jane]]-->"),
        ("<p>a</p><?x Jane?>", "<p>a</p><!--?x Jane?-->"),
    ] {
        assert!(check::<Html>(raw, &keep_undisplayed()).is_err(), "{raw}");
        assert_eq!(rebuilt_under::<Html>(raw, &keep_comments()), kept);
        let mut doc = load_keeping(&format(), raw, ContentClass::Undisplayed).await;
        assert_eq!(
            stripped(doc.stripped()),
            [(ContentClass::Comment, 1)],
            "{raw}"
        );
        assert_classes(&mut doc, &[("a", None)]);
        assert_eq!(encoded(&doc), "<p>a</p>");
    }
    let mut doc = load_keeping(&format(), "<p>a</p><![CDATA[Jane]]>", ContentClass::Comment).await;
    assert_classes(
        &mut doc,
        &[("a", None), ("[CDATA[Jane]]", Some(ContentClass::Comment))],
    );
    let raw = "<!DOCTYPE html><?xml version=\"1.0\"?><p><!-- note --><![CDATA[Jane]]><?pi x?></p>";
    assert_eq!(
        rebuilt_under::<Html>(raw, &keep_comments()),
        "<!DOCTYPE html><!--?xml version=\"1.0\"?--><p><!-- note --><!--[CDATA[Jane]]--><!--?pi x?--></p>"
    );
    // In SVG, a CDATA section is text.
    let raw = "<svg><text><![CDATA[Jane]]></text></svg>";
    assert_eq!(rebuilt(raw), "<svg><text>Jane</text></svg>");
}

/// An image button shows its image, its `alt` in its stead: its `value` is not
/// shown, so it is a form field's value, and its `type` is structure.
#[tokio::test]
async fn an_image_input_value_is_a_form_field() {
    let raw = r#"<input type="image" alt="Map" value="Jane">"#;
    let mut doc = load(raw).await;
    assert_classes(
        &mut doc,
        &[
            ("Map", Some(ContentClass::AltText)),
            ("Jane", Some(ContentClass::FormField)),
        ],
    );
    assert_eq!(encoded(&doc), raw);
}

/// The elements that bound a passage are sorted, as the engine looks them up.
#[test]
fn the_passage_bounds_are_sorted() {
    assert!(Html::READING.blocks.is_sorted());
    assert!(Html::READING.bounds.is_sorted());
}
