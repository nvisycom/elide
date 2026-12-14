//! The rebuild: what it keeps of a document, and how it writes it.

use std::time::{Duration, Instant};

use elide_codec::content::{Charset, ContentData};
use elide_core::ErrorKind;
use elide_core::content::ContentClass;
use elide_core::modality::text::TextReplacement;

use super::super::scan::MAX_ATTRIBUTES;
use super::super::url::css_loads_remote;
use super::super::{Html, dom};
use super::{keep_comments, keep_undisplayed, only_visible, rebuilt, recorded, texts, undisplayed};
use crate::engine::test_util::{
    Doc, check, keeping, rebuild, rebuilt as rebuilt_under, replace, strip, stripped, values,
};
use crate::engine::{Dialect, Rules};

#[test]
fn removes_scripts_plugins_and_event_handlers() {
    let raw = r#"<p onclick="track('jane')">Hi</p><script>var u = {"email":"jane@example.com"};</script><embed src="x.swf"><object data="y"><param name="a">fallback</object><a href=" JavaScript:steal()">x</a><a href="/ok">y</a>"#;
    let out = rebuilt(raw);
    assert_eq!(out, r#"<p>Hi</p><a>x</a><a href="/ok">y</a>"#);
}

#[test]
fn a_handler_after_a_slash_or_unquoted_is_removed() {
    // A browser reads a `/` between attributes like whitespace, so each of
    // these is an `a` with an `onclick` handler.
    let raw = r#"<a/onclick=steal()>x</a><a title="t"/onclick=steal()>y</a><a href=javascript:steal()>z</a>"#;
    let out = rebuilt(raw);
    assert_eq!(out, r#"<a>x</a><a title="t">y</a><a>z</a>"#);
    // Attributes are written apart, so two around a removed one never join.
    let raw = r#"<img src="https://x.test/p.png"alt="Jane">"#;
    let out = rebuilt(raw);
    assert_eq!(out, r#"<img alt="Jane">"#);
}

#[test]
fn a_script_url_spelled_with_html_references_is_removed() {
    // A browser decodes HTML's named references and numeric ones without
    // a `;` before it reads the scheme.
    let raw = r#"<a href="javascript&colon;steal()">x</a><a href="jav&Tab;ascript:steal()">y</a><a href="javascript&#58steal()">z</a>"#;
    let out = rebuilt(raw);
    assert_eq!(out, "<a>x</a><a>y</a><a>z</a>");
}

/// A construct a browser ends before an XML reader would ends where the
/// browser ends it: what follows it is read as markup, and sanitized as such.
#[test]
fn a_construct_a_browser_ends_early_ends_there() {
    for (raw, out) in [
        (
            "<p><!--><img src=x onerror=steal()>--></p>",
            r#"<p><!----><img src="x">--&gt;</p>"#,
        ),
        (
            "<p><!---><img src=x onerror=steal()>--></p>",
            r#"<p><!----><img src="x">--&gt;</p>"#,
        ),
        (
            "<p><!-- a --!><img src=x onerror=steal()>--></p>",
            r#"<p><!-- a --><img src="x">--&gt;</p>"#,
        ),
        (
            "<!DOCTYPE html [<!-- x -->]><p>t</p>",
            "<!DOCTYPE html>]&gt;<p>t</p>",
        ),
        (
            "<p>a</p><![CDATA[><img src=x onerror=alert(1)>]]>",
            r#"<p>a</p><!--[CDATA[--><img src="x">]]&gt;"#,
        ),
        (
            "<p>a</p><?x><img src=x onerror=alert(1)>?>",
            r#"<p>a</p><!--?x--><img src="x">?&gt;"#,
        ),
        (
            "<p><?xml a='>Published'?></p>",
            "<p><!--?xml a='-->Published'?&gt;</p>",
        ),
        (
            "<math><mtext><b><![CDATA[a > b]]></b></mtext></math>",
            "<math><mtext><b><!--[CDATA[a --> b]]&gt;</b></mtext></math>",
        ),
    ] {
        assert_eq!(rebuilt_under::<Html>(raw, &keep_comments()), out, "{raw}");
    }
}

/// A CDATA section outside SVG and MathML is a comment a browser ends at its
/// first `>`: what follows it is shown, and so published.
#[test]
fn a_cdata_section_in_html_ends_at_its_first_gt() {
    let raw = "<p><![CDATA[x>Published]]></p>";
    assert_eq!(rebuilt(raw), "<p>Published]]&gt;</p>");
    assert_eq!(
        rebuilt_under::<Html>(raw, &keep_comments()),
        "<p><!--[CDATA[x-->Published]]&gt;</p>"
    );
}

#[test]
fn an_unclosed_script_runs_to_the_end() {
    let out = rebuilt("<p>a</p><script>var x = 1;");
    assert_eq!(out, "<p>a</p>");
}

#[test]
fn comments_go_unless_the_policy_keeps_them() {
    let raw = "<p>a<!-- ask Jane --></p>";
    assert_eq!(rebuilt(raw), "<p>a</p>");
    assert_eq!(rebuilt_under::<Html>(raw, &keep_comments()), raw);
}

#[test]
fn meta_fields_go_unless_the_policy_keeps_properties_but_render_tags_stay() {
    let raw = r#"<head><meta charset="utf-8"><meta name="viewport" content="w"><meta name="author" content="Jane Roe"><meta http-equiv="content-type" content="text/html"></head>"#;
    let out = rebuilt(raw);
    assert_eq!(
        out,
        r#"<head><meta charset="utf-8"><meta name="viewport" content="w"><meta http-equiv="content-type" content="text/html"></head>"#
    );
    assert_eq!(
        rebuilt_under::<Html>(raw, &keeping([ContentClass::Properties])),
        raw
    );
}

/// A redirect or a cookie acts when the page opens, so it goes whatever the
/// policy, and a `javascript:` redirect with it.
#[test]
fn acting_meta_directives_go_under_every_policy() {
    let raw = r#"<head><meta http-equiv="refresh" content="0;url=javascript:steal()"><meta http-equiv="Set-Cookie" content="id=1"></head>"#;
    let keep = keeping([ContentClass::Properties]);
    assert_eq!(rebuilt_under::<Html>(raw, &keep), "<head></head>");
}

/// A browser decodes character references in a directive's name, so a
/// spelled-out redirect still redirects and is removed with the others.
#[test]
fn an_encoded_acting_directive_is_still_caught() {
    let raw =
        r#"<head><meta http-equiv="re&#102;resh" content="0;url=https://example.com/"></head>"#;
    let keep = keeping([ContentClass::Properties]);
    assert_eq!(rebuilt_under::<Html>(raw, &keep), "<head></head>");
}

/// A tag that names a field is a property, even when it also sets something
/// that renders the page.
#[test]
fn a_rendering_attribute_does_not_keep_a_field() {
    for raw in [
        r#"<head><meta charset="utf-8" name="author" content="Jane Roe"></head>"#,
        r#"<head><meta http-equiv="content-type" name="author" content="Jane Roe"></head>"#,
    ] {
        let out = rebuilt(raw);
        assert_eq!(out, "<head></head>");
    }
}

/// A browser decodes character references and drops tabs, line breaks, and
/// leading control characters before it reads a URL's scheme, so the check does
/// too.
#[test]
fn an_encoded_or_split_script_url_is_still_caught() {
    for href in [
        "&#106;avascript:alert(1)",
        "java&#x09;script:alert(1)",
        "java\tscript:alert(1)",
        "&#x01; javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "data:text/html,<script>alert(1)</script>",
    ] {
        let raw = format!(r#"<a href="{href}">x</a>"#);
        assert_eq!(rebuilt(&raw), "<a>x</a>", "{href}");
    }
}

#[test]
fn frames_go_with_their_inline_or_remote_page() {
    let raw = r#"<p>a</p><iframe srcdoc="<script>s()</script>"></iframe><iframe src="https://x"/><frameset><frame src="b.html"></frameset>"#;
    assert_eq!(rebuilt(raw), "<p>a</p>");
}

/// What the page loads from a server when opened goes; a hyperlink a reader
/// follows, and a resource next to the page, stay.
#[test]
fn remote_loads_go_and_hyperlinks_stay() {
    let raw = r#"<img src="https://t/pixel.gif" alt="logo"><img src="logo.png"><img srcset="a.png 1x, https://t/b.png 2x"><a href="https://site" ping="https://t/ping">site</a><link rel="stylesheet" href="//cdn/x.css"><link rel="stylesheet" href="local.css"><base href="https://t/"><div style="background:url('https://t/bg')">d</div><style>@import "https://t/x.css";</style><style>p{color:red}</style>"#;
    assert_eq!(
        rebuilt(raw),
        r#"<img alt="logo"><img src="logo.png"><img><a href="https://site">site</a><link rel="stylesheet" href="local.css"><div>d</div><style>p{color:red}</style>"#
    );
}

#[test]
fn undisplayed_elements_go_and_findable_ones_stay() {
    let raw = r#"<template><p>Jane</p></template><div hidden><p>Roe</p></div><img hidden src="a.png"><p hidden="until-found">found</p><input type="hidden" value="4111"><dialog><p>closed</p></dialog><dialog open>shown</dialog>"#;
    assert_eq!(
        rebuilt(raw),
        r#"<p hidden="until-found">found</p><dialog open="">shown</dialog>"#
    );
}

/// A conditional comment is markup an old browser runs, so it goes even when
/// the policy keeps comments.
#[test]
fn a_conditional_comment_goes_under_every_policy() {
    let raw = "<!--[if IE]><script>s()</script><![endif]--><!-- kept note -->";
    assert_eq!(
        rebuilt_under::<Html>(raw, &keep_comments()),
        "<!-- kept note -->"
    );
}

/// An element or attribute the allowlist does not name is left out, with what
/// it holds, rather than passed through.
#[test]
fn what_the_allowlist_does_not_name_goes() {
    let raw = r#"<p data-user="jane@example.com" itemprop="author" class="c">a</p><x-card><span>Jane</span></x-card><xmp><b>raw</b></xmp><p>b</p>"#;
    let sanitized = rebuild::<Html>(raw, &strip()).expect("sanitize");
    assert_eq!(sanitized.text, r#"<p class="c">a</p><p>b</p>"#);
    assert_eq!(
        stripped(&sanitized.stripped),
        [(ContentClass::ApplicationData, 4)]
    );
}

#[test]
fn a_meta_tag_repeating_an_attribute_goes_under_every_policy() {
    let raw = r#"<head><meta name="viewport" name="author" content="Jane Roe"></head>"#;
    let keep = keeping([ContentClass::Properties]);
    assert_eq!(rebuilt_under::<Html>(raw, &keep), "<head></head>");
}

/// A browser reads the first of a repeated attribute; the copy it ignores is
/// left out, as content never displayed, whatever the policy.
#[test]
fn a_repeated_attribute_is_written_once() {
    let raw = r#"<p title="a" TITLE="Jane Roe">x</p>"#;
    for policy in [strip(), keep_undisplayed()] {
        let rebuilt = rebuild::<Html>(raw, &policy).expect(raw);
        assert_eq!(rebuilt.text, r#"<p title="a">x</p>"#);
        assert_eq!(
            stripped(&rebuilt.stripped),
            [(ContentClass::Undisplayed, 1)]
        );
    }
}

#[test]
fn accessible_names_stay() {
    let raw = r#"<button aria-label="Close" role="button">x</button>"#;
    assert_eq!(rebuilt(raw), raw);
}

#[test]
fn svg_draws_and_its_active_parts_go() {
    let raw = r##"<svg viewBox="0 0 10 10" data-x="1"><script>s()</script><a href="https://site"><text x="1">Jane</text></a><set attributeName="href" to="javascript:s()"/><use href="#i"/><image href="https://t/p.png"/><foreignObject><p>Roe</p></foreignObject><g display="none"><text>hidden</text></g><metadata>by Jane</metadata></svg>"##;
    assert_eq!(
        rebuilt(raw),
        r##"<svg viewBox="0 0 10 10"><a href="https://site"><text x="1">Jane</text></a><use href="#i"/><image/></svg>"##
    );
}

/// An HTML element a browser does not allow inside SVG ends it, and what
/// follows is read as HTML again: there a `<circle/>` is an unknown element the
/// self-closing flag does not close, holding the rest.
#[test]
fn an_html_element_ends_svg() {
    let raw = r#"<svg><p onclick="x()">a</p><circle r="1"/></svg>b"#;
    assert_eq!(rebuilt(raw), "<svg/><p>a</p>");
}

#[test]
fn mathml_renders_and_annotations_go() {
    let raw = r#"<math><semantics><mi>x</mi><annotation encoding="TeX">Jane</annotation></semantics><mphantom><mi>y</mi></mphantom></math>"#;
    assert_eq!(
        rebuilt(raw),
        "<math><semantics><mi>x</mi></semantics></math>"
    );
}

/// In `width=3/>` the `/` is the value's, as a browser reads it.
#[test]
fn a_self_closing_flag_survives_an_unquoted_value() {
    let raw = "<svg><rect width=2 /><rect width=3/></svg>";
    assert_eq!(
        rebuilt(raw),
        r#"<svg><rect width="2"/><rect width="3/"/></svg>"#
    );
}

/// HTML's document type is never fetched, so it stays.
#[test]
fn an_html_document_type_stays() {
    let xhtml = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><p>a</p>"#;
    assert_eq!(rebuilt(xhtml), xhtml);
}

#[test]
fn the_record_names_each_removal_by_what_it_is() {
    let raw = r#"<head><meta name="author" content="Jane"></head><!-- note --><p onclick="x()">a</p><script>s()</script><object>o</object>"#;
    let rebuilt = rebuild::<Html>(raw, &strip()).expect("sanitize");
    assert_eq!(
        stripped(&rebuilt.stripped),
        [
            (ContentClass::Properties, 1),
            (ContentClass::Comment, 1),
            (ContentClass::Script, 2),
            (ContentClass::Control, 1),
        ]
    );
}

#[test]
fn check_refuses_what_a_rebuild_would_change() {
    let policy = strip();
    assert!(check::<Html>("<p>clean</p>", &policy).is_ok());
    assert!(check::<Html>("<p>a<!-- x --></p>", &policy).is_err());
    assert!(check::<Html>(r#"<p data-x="1">a</p>"#, &policy).is_err());
    // Canonical too: a browser reads these alike, but a rebuild writes one.
    assert!(check::<Html>("<p title=x>a</p>", &policy).is_err());
    let error = check::<Html>("<ul><li>a</ul>", &policy).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Sanitization);
}

/// Content of a class the policy strips is refused in an output, wherever a
/// policy that keeps it let it through.
#[test]
fn check_refuses_what_the_policy_strips() {
    for raw in [
        r#"<head><meta name="author" content="Jane"></head>"#,
        "<p>a<!-- Jane --></p>",
        "<p>a<span hidden>Jane</span></p>",
        r#"<p title="a" title="Jane">x</p>"#,
        "<p>a<?Jane?></p>",
    ] {
        assert!(check::<Html>(raw, &strip()).is_err(), "{raw}");
    }
}

/// Kept, content never displayed is written as what it otherwise is, and what
/// it holds is recorded as such.
#[test]
fn kept_undisplayed_content_is_rebuilt_and_located() {
    let raw = concat!(
        r#"<p>a<span hidden>Jane<script>s()</script></span></p>"#,
        r#"<p hidden>b<p>c</p><input type="hidden" value="1"><b title="t" title="u">d</b>"#,
        "<math><mphantom><mi>x</mi></mphantom><annotation-xml>y</annotation-xml></math>",
    );
    let rebuilt = rebuild::<Html>(raw, &keep_undisplayed()).expect("sanitize");
    assert_eq!(
        rebuilt.text,
        concat!(
            r#"<p>a<span hidden>Jane</span></p>"#,
            r#"<p hidden>b</p><p>c</p><input type="hidden" value="1"><b title="t">d</b>"#,
            "<math><mphantom><mi>x</mi></mphantom></math>",
        )
    );
    assert_eq!(
        stripped(&rebuilt.stripped),
        [(ContentClass::Undisplayed, 2), (ContentClass::Script, 1)]
    );
    assert_eq!(undisplayed(&rebuilt), ["Jane", "b", "1", "x"]);
    assert!(check::<Html>(&rebuilt.text, &keep_undisplayed()).is_ok());
}

/// Untouched text and references are written one canonical way.
#[test]
fn a_rebuild_writes_text_and_references_canonically() {
    let raw = "\u{feff}<p title=\"a&amp;b\">Jane&nbsp;Roe &lt; x&#46;y</p><br><br/><img alt=x>";
    assert_eq!(
        rebuilt(raw),
        "\u{feff}<p title=\"a&amp;b\">Jane&nbsp;Roe &lt; x.y</p><br><br><img alt=\"x\">"
    );
}

/// An enumerated keyword is compared untrimmed: `" hidden "` is no input type
/// and no `hidden` value a browser knows, so the first input shows and the
/// paragraph is hidden outright.
#[test]
fn keywords_are_compared_as_written() {
    let raw = r#"<input type=" hidden " value="Draft"><input type="HIDDEN" value="x"><p hidden=" until-found ">Jane</p>"#;
    assert_eq!(rebuilt(raw), r#"<input type=" hidden " value="Draft">"#);
}

#[test]
fn an_undisplayed_svg_root_goes() {
    let raw = r#"<svg display=" none "><text>Jane</text></svg><p>Roe</p>"#;
    assert_eq!(rebuilt(raw), "<p>Roe</p>");
}

/// An SVG `display` is read as CSS: its comments taken out, in any case, and
/// one holding an escape taken for `none`.
#[test]
fn an_svg_display_is_read_as_css() {
    for display in ["none/**/", "/* x */ NONE", "\tnone\n", "n\\6fne", "\\none"] {
        let raw = format!(r#"<svg><text display="{display}">Draft</text></svg>"#);
        let out = rebuilt(&raw);
        assert_eq!(out, "<svg/>", "{display}");
        let kept = rebuild::<Html>(&raw, &keep_undisplayed()).expect(&raw);
        assert_eq!(undisplayed(&kept), ["Draft"], "{display}");
    }
    for display in ["inline", "none !important", "none;"] {
        let raw = format!(r#"<svg><text display="{display}">Shown</text></svg>"#);
        assert!(rebuilt(&raw).contains("Shown"), "{display}");
    }
}

/// A reference standing for the comma between candidates still separates them.
#[test]
fn a_remote_srcset_candidate_behind_a_reference_goes() {
    let raw =
        r#"<img srcset="a.png&#44;https://t/p.png 2x" alt="x"><img srcset="a.png 1x, b.png 2x">"#;
    assert_eq!(
        rebuilt(raw),
        r#"<img alt="x"><img srcset="a.png 1x, b.png 2x">"#
    );
}

/// A browser reads markup inside a `<textarea>` or `<title>` as its text, and
/// so does the rebuild, writing it escaped.
#[test]
fn markup_inside_a_textarea_or_title_is_its_text() {
    for (raw, out) in [
        (
            "<textarea><x-note>Draft</x-note></textarea>",
            "<textarea>&lt;x-note&gt;Draft&lt;/x-note&gt;</textarea>",
        ),
        (
            "<title>a<b>b</b></title>",
            "<title>a&lt;b&gt;b&lt;/b&gt;</title>",
        ),
        (
            "<textarea/><i>Draft</i></textarea>",
            "<textarea>&lt;i&gt;Draft&lt;/i&gt;</textarea>",
        ),
    ] {
        assert_eq!(rebuilt(raw), out, "{raw}");
    }
    let raw = "<title>Jane &amp; Roe</title><textarea>notes</textarea>";
    assert_eq!(rebuilt(raw), raw);
}

/// A hidden element ends where a browser ends it, not only at its end tag; and
/// a self-closing flag does not end a non-void one.
#[test]
fn a_hidden_element_ends_where_a_browser_ends_it() {
    assert_eq!(
        rebuilt("<p hidden>Draft<p>Published</p>"),
        "<p>Published</p>"
    );
    assert_eq!(
        rebuilt("<ul><li hidden>Jane<li>Roe</ul>"),
        "<ul><li>Roe</li></ul>"
    );
    assert_eq!(rebuilt("<div hidden/>Jane</div>Roe"), "Roe");
    assert_eq!(
        rebuilt(r#"<svg><g display="none"><text>Jane</text><p>Roe</p>"#),
        "<svg/><p>Roe</p>"
    );
}

/// An element that leaves SVG ends it, left out or not.
#[test]
fn leaving_svg_through_a_removed_element() {
    let raw = r#"<svg><p hidden></p><a title="Label">x</a></svg>"#;
    assert_eq!(rebuilt(raw), r#"<svg/><a title="Label">x</a>"#);
}

/// An SVG style sheet a breakout ends is closed there, so what follows stays.
#[test]
fn a_breakout_closes_an_svg_style_sheet() {
    let raw = "<svg><style>@import url(https://t/a.css);<p>Roe</p>";
    let rebuilt = rebuild::<Html>(raw, &strip()).expect(raw);
    assert_eq!(rebuilt.text, "<svg/><p>Roe</p>");
    assert_eq!(stripped(&rebuilt.stripped), [(ContentClass::Link, 1)]);
}

/// HTML inside an SVG `desc` stays in SVG, which resumes after it.
#[test]
fn html_inside_an_integration_point_stays_in_svg() {
    let raw = r#"<svg><desc><span>Note</span></desc><circle r="5"/></svg><math><mi><b>x</b></mi><mn>1</mn></math>"#;
    assert_eq!(rebuilt(raw), raw);
}

/// A browser reads the first of a repeated attribute, so a removed first one
/// does not hand its place to the next.
#[test]
fn a_removed_first_attribute_is_not_replaced_by_a_repeat() {
    let raw = r#"<img src="https://t/p.png" src="/local.png" alt="x">"#;
    assert_eq!(rebuilt(raw), r#"<img alt="x">"#);
}

/// A reference in an SVG style sheet is decoded before the remote-load check,
/// as a browser decodes it; one in an HTML style sheet is read as written.
#[test]
fn a_remote_import_spelled_with_references_in_svg_goes() {
    for raw in [
        "<svg><style>@import url(https&#58;//t/a.css);</style></svg>",
        r#"<svg><style>@import "https&#x3a;//t/a.css";</style></svg>"#,
    ] {
        assert_eq!(rebuilt(raw), "<svg/>", "{raw}");
    }
    for raw in [
        "<style>p { content: 'https&#58;//t' }</style>",
        r#"<style>p { background: url("https&#58;//local.png") }</style>"#,
    ] {
        assert_eq!(rebuilt(raw), raw, "{raw}");
    }
    // A comment or a tag in an HTML style sheet is text the CSS reads.
    for raw in [
        "<style><!-- @import url(https://t/a.css); --></style><p>a</p>",
        "<style><b>@import url(https://t/a.css);</b></style><p>a</p>",
    ] {
        assert_eq!(rebuilt(raw), "<p>a</p>", "{raw}");
    }
    let raw = "<style><!-- p { color: red } --></style>";
    assert_eq!(rebuilt(raw), raw);
}

/// The root of SVG or MathML honours its self-closing flag, even removed.
#[test]
fn a_removed_self_closing_svg_root_holds_nothing() {
    only_visible("<svg hidden/><math hidden/><p>Visible</p>");
    // The `/` belongs to the unquoted value, so the root holds what follows,
    // up to its end tag or an HTML element that breaks out of it.
    for raw in [
        r#"<svg display="none" id=x/>Secret</svg><p>Visible</p>"#,
        r#"<svg display="none" id=x/>Secret<p>Visible</p>"#,
        // The `/` belongs to `id`, so `desc` stays open and holds the `p`.
        r#"<svg hidden><desc id=x/><p>Secret</p></desc></svg><p>Visible</p>"#,
        // An SVG `mi` is not a MathML integration point, so the `p` breaks
        // out; a browser ignores the `</svg>` left after it.
        "<svg hidden><mi>Secret<p>Visible</p></svg>",
    ] {
        only_visible(raw);
    }
}

/// A text element inside a removed element reads its body as text up to its own
/// end tag, so an end tag in that text does not end the removal.
#[test]
fn a_text_element_in_a_removed_element_holds_its_end_tags() {
    for raw in [
        "<svg hidden><desc><textarea></svg>Secret</textarea></desc></svg><p>Visible</p>",
        "<p hidden><script></p>Secret</script></p><p>Visible</p>",
        "<script></p>Secret</script><p>Visible</p>",
    ] {
        only_visible(raw);
    }
}

/// Inside a removed element, each open element reads what follows in its own
/// vocabulary.
#[test]
fn a_removed_region_reads_each_element_in_its_own_vocabulary() {
    for raw in [
        "<svg hidden><desc><svg><title></svg></desc></svg><p>Visible</p>",
        "<svg hidden><desc><div><title></svg></title></div></desc></svg><p>Visible</p>",
        "<svg hidden><desc><textarea></svg></textarea></desc></svg><p>Visible</p>",
        // The breakout `p` closes the SVG, then the hidden paragraph.
        "<p hidden>Secret<svg><p>Visible</p>",
    ] {
        only_visible(raw);
    }
}

/// A void element in a removed region holds nothing.
#[test]
fn a_void_element_in_a_removed_region_opens_nothing() {
    for raw in [
        "<math hidden><mi><p>x<hr><mglyph><title></math><p>Visible</p>",
        "<math hidden><mi><p>x<hr/><mglyph><title></math><p>Visible</p>",
        "<div hidden><br>Secret</div><p>Visible</p>",
    ] {
        only_visible(raw);
    }
}

/// A start tag that closes what is open in the removed element, and then the
/// removed element itself, ends the removal.
#[test]
fn an_implied_close_through_a_removed_element_ends_it() {
    let raw = r#"<select><optgroup hidden><option>Secret<optgroup label="Public"><option>Visible</select><p>After</p>"#;
    assert_eq!(
        rebuilt(raw),
        r#"<select><optgroup label="Public"><option>Visible</option></optgroup></select><p>After</p>"#
    );
}

/// A browser reads a carriage return as a line feed, so one ends an unquoted
/// value and starts another attribute.
#[test]
fn a_carriage_return_separates_attributes() {
    for raw in [
        "<a title=x\ronclick=alert(1)>a</a>",
        "<a title=\"x\"\ronclick=alert(1)>a</a>",
        "<a\ronclick=alert(1)>a</a>",
    ] {
        let out = rebuilt(raw);
        assert!(!out.contains("onclick"), "{raw:?} -> {out:?}");
    }
}

/// An `mglyph` or `malignmark` in a MathML token element stays MathML, so a
/// `title` in it is not HTML text and `</math>` still ends the math.
#[test]
fn mglyph_and_malignmark_stay_mathml() {
    for raw in [
        "<math hidden><mi><mglyph><title></math><p>Visible</p>",
        "<math hidden><mi><malignmark><title></math><p>Visible</p>",
        // Other children of `mi` are HTML: a `title` there is text.
        "<math hidden><mi><b><title></math></title></b></mi></math><p>Visible</p>",
    ] {
        only_visible(raw);
    }
    // Under an HTML element in `mi`, an `mglyph` is HTML: its self-closing
    // flag is ignored and it holds what follows.
    for raw in [
        "<math><mi><span><mglyph hidden/>Secret</mglyph></span></mi></math>",
        "<math><mi><span><p>a<p>b</p><mglyph hidden/>Secret</mglyph></span></mi></math>",
    ] {
        let out = rebuilt(raw);
        assert!(!out.contains("Secret"), "{out}");
    }
    // A second `<p>` closes the first, so after its end the `mglyph` is
    // right in `mi` again and its self-closing flag holds.
    let raw = "<math><mi><p>a<p>b</p><mglyph/>Visible</mi></math><p>After</p>";
    assert_eq!(
        rebuilt(raw),
        "<math><mi><p>a</p><p>b</p>Visible</mi></math><p>After</p>"
    );
    // A kept `mi` holding a self-closed `mglyph` does not hold what follows.
    let out = rebuilt("<math><mi><mglyph/>x</mi></math><p>Visible</p>");
    assert_eq!(out, "<math><mi>x</mi></math><p>Visible</p>");
}

/// An SVG presentation attribute is CSS, whose `url()` may load from a server;
/// a reference into the document stays.
#[test]
fn svg_paint_that_loads_from_a_server_is_removed() {
    for key in [
        "fill",
        "stroke",
        "filter",
        "clip-path",
        "mask",
        "marker-start",
        "marker-mid",
        "marker-end",
    ] {
        let raw = format!(
            r#"<svg><rect width="1" height="1" {key}="url(https://example.test/p.svg#g)"/></svg>"#
        );
        let out = rebuilt(&raw);
        assert!(!out.contains("example.test"), "{out}");
        let raw = format!(r#"<svg><rect {key}="URL( '&#x2f;/example.test/p')"/></svg>"#);
        let out = rebuilt(&raw);
        assert!(!out.contains("example.test"), "{out}");
        let raw = format!(r##"<svg><rect {key}="url(#g)"/></svg>"##);
        assert_eq!(rebuilt(&raw), raw);
    }
}

/// A browser ends an HTML `<style>` at the first `</style`, whatever an XML
/// reader would see around it: what follows is markup, sanitized as such.
#[test]
fn a_style_ends_at_its_first_end_tag() {
    for raw in [
        "<style><!--</style><img src=x onerror=alert(1)>--></style>",
        "<style><!--</STYLE ><img src=x onerror=alert(1)>--></style>",
        "<style><![CDATA[</style><img src=x onerror=alert(1)>]]></style>",
        "<style><?x </style><img src=x onerror=alert(1)>?></style>",
        r#"<style><x a="</style><img src=x onerror=alert(1)>"></style>"#,
        "<style><!DOCTYPE </style/><img src=x onerror=alert(1)>></style>",
        "<style><!--</style\t><img src=x onerror=alert(1)>--></style>",
        "<style><!--</style/><img src=x onerror=alert(1)>--></style>",
    ] {
        let out = rebuilt(raw);
        assert!(!out.contains("onerror"), "{raw}: {out}");
        assert!(out.contains(r#"<img src="x">"#), "{raw}: {out}");
    }
    let raw = "<style><!--</style\n--></style>";
    assert_eq!(rebuilt(raw), "<style><!--</style>");
    // An ordinary comment in a style sheet stays.
    let raw = "<style><!-- p { color: red } --></style><p>a</p>";
    assert_eq!(rebuilt(raw), raw);
}

/// A style sheet nested in an SVG one is part of its text: a remote load in
/// either takes the sheet.
#[test]
fn a_nested_svg_style_sheet_is_read_with_its_sheet() {
    for raw in [
        r#"<svg><style>@import "https://example.test/a.css";<style></style></style></svg>"#,
        r#"<svg><style><style></style>@import "https://example.test/a.css";</style></svg>"#,
    ] {
        let rebuilt = rebuild::<Html>(raw, &strip()).expect(raw);
        assert_eq!(rebuilt.text, "<svg/>", "{raw}");
        assert_eq!(stripped(&rebuilt.stripped), [(ContentClass::Link, 1)]);
    }
    let raw = "<svg><style>rect { fill: red }</style></svg>";
    assert_eq!(rebuilt(raw), raw);
}

/// With script on, a browser never shows a `<noscript>`, whose body it reads as
/// text up to the first `</noscript`; a reader without script would read that
/// text as markup, so it goes whatever the policy keeps.
#[test]
fn a_noscript_goes_under_every_policy() {
    for (raw, out) in [
        (
            r#"<noscript><p title="</noscript><img src=x onerror=alert(1)>"></p></noscript>"#,
            r#"<img src="x">"&gt;<p></p>"#,
        ),
        (
            "<noscript><style></noscript><img src=x onerror=alert(1)></style></noscript>",
            r#"<img src="x">"#,
        ),
        (
            "<noscript><!--</NOSCRIPT><img src=x onerror=alert(1)>--></noscript>",
            r#"<img src="x">--&gt;"#,
        ),
        (
            r#"<noscript><p title="a">Enable script</p></noscript><p>b</p>"#,
            "<p>b</p>",
        ),
    ] {
        for policy in [strip(), keep_comments(), keep_undisplayed()] {
            let rebuilt = rebuild::<Html>(raw, &policy).expect(raw);
            assert_eq!(rebuilt.text, out, "{raw}");
            assert_eq!(
                stripped(&rebuilt.stripped)[0],
                (ContentClass::Undisplayed, 1)
            );
        }
    }
}

/// CSS reads its escapes and comments before its tokens, so a remote load
/// spelled with them is still caught, in a style attribute, a style sheet and
/// an SVG presentation attribute.
#[test]
fn a_remote_css_load_spelled_with_escapes_or_comments_goes() {
    for css in [
        r"background: url(htt\70s://example.test/a.png)",
        r"background: url(htt\000070 s://example.test/a.png)",
        r"background: u\72l(https://example.test/a.png)",
        r"background: \75 rl(https://example.test/a.png)",
        r"background: url('ht\tps://example.test/a.png')",
        "background: url('ht\\\ntps://example.test/a.png')",
        r"background: url(\2f\2f example.test/a.png)",
        r"background: image-set('https://example.test/a.png' 1x)",
        r"background: -webkit-image-set('https://example.test/a.png' 1x)",
        r"background:\55rl(https://example.test/a.png)",
        r"background: url(\48ttps://example.test/a.png)",
        r"background: url(\48TTPS://example.test/a.png)",
        r"background: url(/**/https://example.test/a.png)",
        r"background: ur/**/l(https://example.test/a.png)",
    ] {
        let raw = format!(r#"<p style="{css}">a</p>"#);
        let out = rebuilt(&raw);
        assert_eq!(out, "<p>a</p>", "{raw}");
        let raw = format!("<style>p {{ {css} }}</style><p>a</p>");
        assert_eq!(rebuilt(&raw), "<p>a</p>", "{raw}");
    }
    for css in [
        r#"@im\70ort "https://example.test/a.css";"#,
        r#"@import/**/"https://example.test/a.css";"#,
        r#"@\69mport 'https://example.test/a.css';"#,
        r#"@\49mport 'https://example.test/a.css';"#,
        r#"@import '\48ttps://example.test/a.css';"#,
        r#"@font-face { src: src("https://example.test/f.woff") }"#,
    ] {
        let raw = format!("<style>{css}</style><p>a</p>");
        assert_eq!(rebuilt(&raw), "<p>a</p>", "{raw}");
    }
    let raw = r#"<svg><rect fill="url(htt\70s://example.test/p#g)"/></svg>"#;
    assert!(!rebuilt(raw).contains("example.test"));
    // A local reference and an escape that loads nothing stay.
    let raw = r#"<p style="background: url(\2f a.png); content: '\201C'">a</p>"#;
    assert_eq!(rebuilt(raw), raw);
}

/// An SVG attribute read as text keeps a value that only names a URL.
#[test]
fn svg_text_attributes_naming_a_url_stay() {
    for raw in [
        r#"<svg aria-label="Example: url(https://example.test/a.png)"/>"#,
        r#"<svg><rect aria-describedby="x" class="url(https://example.test/a.png)"/></svg>"#,
    ] {
        assert_eq!(rebuilt(raw), raw);
    }
}

/// CSS reads a backslash before a line break as a line continuation, so the
/// break is not dropped as a URL parser would drop it before reading CSS.
#[test]
fn a_css_line_continuation_does_not_hide_a_remote_load() {
    let escaped = "url('\\20\\\n\\68ttps://example.test/p.svg#g')";
    for raw in [
        format!(r#"<svg><rect fill="{escaped}"/></svg>"#),
        format!(r#"<svg><rect style="fill: {escaped}"/></svg>"#),
        format!(r#"<p style="background: {escaped}">a</p>"#),
        format!("<style>p {{ background: {escaped} }}</style><p>a</p>"),
        format!("<svg><style>rect {{ fill: {escaped} }}</style></svg>"),
    ] {
        let out = rebuilt(&raw);
        assert!(!out.contains("example.test"), "{raw}: {out}");
    }
}

/// Only an end tag of the element's own name ends a style sheet.
#[test]
fn a_longer_end_tag_name_does_not_end_a_style_sheet() {
    let raw = r#"<style>p::after{content:"</stylesheet>"}</style><p>a</p>"#;
    assert_eq!(rebuilt(raw), raw);
}

/// Text is written escaped, so no removal joins what is left around it into a
/// reference.
#[test]
fn a_removal_never_joins_text_into_a_reference() {
    // The text reads `&amp;` as written; joined, it would read `&`.
    assert_eq!(rebuilt("<p>&am<!-- note -->p;</p>"), "<p>&amp;amp;</p>");
    assert_eq!(rebuilt("<p>&am<b hidden>x</b>p;</p>"), "<p>&amp;amp;</p>");
    // A number without its `;` reads as its character either way.
    assert_eq!(rebuilt("<p>&#38<!-- note -->4;</p>"), "<p>&amp;4;</p>");
    assert_eq!(
        rebuilt("<p>&<b hidden>x</b>#60;script&gt;</p>"),
        "<p>&amp;#60;script&gt;</p>"
    );
    assert_eq!(rebuilt("<p>&am<b hidden>x</b>px</p>"), "<p>&amp;ampx</p>");
    assert_eq!(rebuilt("<p>a&amp<b hidden>x</b>;</p>"), "<p>a&amp;;</p>");
    assert_eq!(rebuilt("<p>&amp;<!-- note -->p;</p>"), "<p>&amp;p;</p>");
    assert_eq!(rebuilt("<p>a&<!-- note --> b</p>"), "<p>a&amp; b</p>");
}

/// In SVG or MathML, right in a token element too, a CDATA section is text; in
/// HTML read inside them, a browser reads it as a comment ended at its first
/// `>`.
#[test]
fn a_cdata_section_in_svg_or_mathml_is_text() {
    for (raw, out) in [
        (
            "<svg><text><![CDATA[a > b]]></text></svg>",
            "<svg><text>a &gt; b</text></svg>",
        ),
        (
            "<math><mtext><![CDATA[a > b]]></mtext></math>",
            "<math><mtext>a &gt; b</mtext></math>",
        ),
        (
            "<math><mrow><mi></mrow><![CDATA[a > b]]></math>",
            "<math><mrow><mi/></mrow>a &gt; b</math>",
        ),
        (
            "<math><mtext></p><![CDATA[a > b]]></mtext></math>",
            "<math><mtext><p></p>a &gt; b</mtext></math>",
        ),
        (
            "<math><mtext><b><![CDATA[a > b]]></b></mtext></math>",
            "<math><mtext><b><!--[CDATA[a --> b]]&gt;</b></mtext></math>",
        ),
        (
            "<svg><desc><p><![CDATA[a > b]]></p></desc></svg>",
            "<svg><desc><p><!--[CDATA[a --> b]]&gt;</p></desc></svg>",
        ),
        (
            "<math><mtext><b><i>x</b><![CDATA[Note]]></mtext></math>",
            "<math><mtext><b><i>x</i></b><i>Note</i></mtext></math>",
        ),
    ] {
        assert_eq!(rebuilt_under::<Html>(raw, &keep_comments()), out, "{raw}");
    }
}

#[test]
fn an_unquoted_value_ending_in_a_quote_reads_as_a_browser_reads_it() {
    let raw = "<svg><circle id=x'' /><rect/></svg>";
    assert_eq!(rebuilt(raw), r#"<svg><circle id="x''"/><rect/></svg>"#);
}

/// An end tag closing an element open around a hidden one ends it there, as a
/// list's end tag ends a list item left open in it.
#[test]
fn an_end_tag_closing_an_element_around_ends_it() {
    for (raw, out, kept, hidden) in [
        (
            "<ul><li hidden>Draft</ul>Published",
            "<ul></ul>Published",
            "<ul><li hidden>Draft</li></ul>Published",
            "Draft",
        ),
        (
            "<p><span hidden>a</p>b",
            "<p></p>b",
            "<p><span hidden>a</span></p>b",
            "a",
        ),
        (
            "<div><p hidden>a<b>c</div>d",
            "<div></div><b>d</b>",
            "<div><p hidden>a<b>c</b></p></div><b>d</b>",
            "ac",
        ),
    ] {
        assert_eq!(rebuilt(raw), out, "{raw}");
        let rebuilt = rebuild::<Html>(raw, &keep_undisplayed()).expect(raw);
        assert_eq!(rebuilt.text, kept);
        assert_eq!(undisplayed(&rebuilt).concat(), hidden, "{raw}");
        assert!(
            check::<Html>(&rebuilt.text, &keep_undisplayed()).is_ok(),
            "{raw}"
        );
    }
    // An element between them that keeps a browser from closing it does not.
    for raw in [
        "<div><object hidden>a</div>more secret",
        "<li><ul><span hidden>a</li>more secret",
        "<body><span hidden>a</body>more secret",
    ] {
        let out = rebuilt(raw);
        assert!(!out.contains("secret"), "{raw}: {out}");
    }
}

/// A browser starts a list item, a description, or a button after closing the
/// one open, so what follows a hidden one is hidden with it; text after a
/// table is shown.
#[test]
fn a_hidden_item_holds_what_follows_it() {
    for raw in [
        "<ul><li><div>a<li hidden>secret</div>more secret</ul>",
        "<dl><dd><div>a<dd hidden>secret</div>more secret</dl>",
        "<button><div>a<button hidden>secret</div>more secret</button>",
    ] {
        let out = rebuilt(raw);
        assert!(!out.contains("secret"), "{out}");
    }
    assert_eq!(
        rebuilt("<table><tr><td hidden>Draft</table>Published"),
        "<table><tbody><tr></tr></tbody></table>Published"
    );
}

/// An end tag a browser ignores, because an element open inside the one being
/// left out keeps it from closing it, does not end the removal.
#[test]
fn an_end_tag_held_open_by_an_element_inside_does_not_end_a_removal() {
    for raw in [
        "<div hidden><table><tr><td>a</div>more secret</td></tr></table></div>",
        "<div hidden><svg><foreignObject><p>a</div>more secret",
        "<span hidden><div>a</span>more secret",
        "<form hidden><div>a</form>more secret",
        "<li hidden><ul><li>a</li></ul></ol>more secret",
        "<div hidden><div><table><tr><td>a</div></div>secret",
        "<span hidden><span><div>a</span></span>secret",
        "<svg hidden><g><foreignObject><b></g></svg>secret",
        "<div hidden><svg><desc></div>secret",
    ] {
        let out = rebuilt(raw);
        assert!(!out.contains("secret"), "{raw}: {out}");
    }
    // One that closes everything open inside it does.
    for raw in [
        "<div hidden><p>a<span>b</div><p>Visible</p>",
        "<math hidden><mi><mglyph><title></math><p>Visible</p>",
        "<div hidden><div><p>a</div></div><p>Visible</p>",
        "<div hidden><svg><g></div><p>Visible</p>",
    ] {
        only_visible(raw);
    }
}

/// An end tag in SVG or MathML closes them as a browser does; what follows is
/// read in the vocabulary it is then in.
#[test]
fn an_end_tag_in_svg_or_mathml_closes_its_ancestor() {
    for raw in [
        "<math><mtext></math><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<svg><desc></svg><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<div><svg><g></div><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<svg></br><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<math></br><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<svg><g></p><![CDATA[><img src=x onerror=alert(1)>]]>",
    ] {
        let out = rebuilt_under::<Html>(raw, &keep_comments());
        assert!(!out.contains("onerror"), "{raw}: {out}");
        assert!(out.contains(r#"<img src="x">"#), "{raw}: {out}");
    }
    assert_eq!(
        rebuilt("<math><mtext></math><![CDATA[Note]]><p>a</p>"),
        "<math><mtext/></math><p>a</p>"
    );
    assert_eq!(
        rebuilt("<math><mtext><b></math></b><![CDATA[Note]]></mtext></math>"),
        "<math><mtext><b></b>Note</mtext></math>"
    );
    assert_eq!(
        rebuilt("<svg><g></p><![CDATA[Jane]]><p>a</p>"),
        "<svg><g/></svg><p></p><p>a</p>"
    );
}

#[test]
fn a_mixed_slash_prefix_reaches_a_server() {
    assert_eq!(
        rebuilt(
            r#"<img src="/\example.test/p.png"><img src="\/example.test/p.png"><img src="/p.png" alt="ok">"#
        ),
        r#"<img><img><img src="/p.png" alt="ok">"#
    );
}

#[test]
fn every_image_set_candidate_is_checked() {
    for css in [
        "background:image-set(linear-gradient(red,blue) 1x, 'https://example.test/p.png' 2x)",
        "background:image-set('a)b.png' 1x, 'https://example.test/p.png' 2x)",
        r"background:image-set('a\'b)' 1x, 'https://example.test/p.png' 2x)",
        r#"background:image-set("a\"b)" 1x, "https://example.test/p.png" 2x)"#,
        r"background:image-set(a\)b 1x, 'https://example.test/p.png' 2x)",
    ] {
        assert!(css_loads_remote(css), "{css}");
    }
    assert!(!css_loads_remote(
        "background:image-set(linear-gradient(red,blue) 1x, 'p.png' 2x)"
    ));
}

/// A `&` in a removed style sheet goes with it.
#[test]
fn a_reference_goes_with_a_removed_style_sheet() {
    for lead in ["", "a"] {
        for pad in 0..20 {
            let title = format!("{lead}{}", "é".repeat(pad));
            let raw = format!(
                "<svg><style>@import \"https://x.test/a.css\";é&am</style><p title=\"{title}\">p;</p>"
            );
            assert_eq!(rebuilt(&raw), format!("<svg/><p title=\"{title}\">p;</p>"));
        }
    }
}

/// Text joined across many removals is written in linear time.
#[test]
fn text_joined_across_many_removals_stays_linear() {
    let raw = format!("<p>&{}</p>", "ab<!---->".repeat(100_000));
    let started = Instant::now();
    let out = rebuilt(&raw);
    assert!(out.starts_with("<p>&amp;abab"), "{}", &out[..40]);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_rebuilt_text_maps_onto_where_it_was() {
    let raw = r#"<p onclick="x()">a</p><script>s()</script><p>Jane</p><img alt="Jane &amp; Roe">"#;
    let rebuilt = rebuild::<Html>(raw, &strip()).expect("sanitize");
    assert_eq!(
        rebuilt.text,
        r#"<p>a</p><p>Jane</p><img alt="Jane &amp; Roe">"#
    );
    let at = rebuilt.text.find("Jane").unwrap();
    let from = raw.find("Jane").unwrap();
    assert_eq!(
        rebuilt.offsets().raw_ranges(at..at + 4),
        vec![from..from + 4]
    );
    // An escape maps onto the reference it was read from.
    let at = rebuilt.text.find("&amp;").unwrap();
    let from = raw.find("&amp;").unwrap();
    assert_eq!(
        rebuilt.offsets().raw_ranges(at..at + 5),
        vec![from..from + 5]
    );
}

/// A text a browser decodes differently than it is spelled maps onto its
/// spelling: a reference without its `;` before a tag, a carriage return.
#[test]
fn text_maps_onto_its_spelling() {
    let raw = "<p>Q&#38<br>a\r\nb</p>";
    let rebuilt = rebuild::<Html>(raw, &strip()).expect("sanitize");
    assert_eq!(rebuilt.text, "<p>Q&amp;<br>a\nb</p>");
    let at = rebuilt.text.find("Q&amp;").unwrap();
    assert_eq!(rebuilt.offsets().raw_ranges(at..at + 6), vec![3..8]);
    assert_eq!(rebuilt.offsets().raw_ranges(at + 1..at + 6), vec![4..8]);
    let at = rebuilt.text.find("a\nb").unwrap();
    assert_eq!(rebuilt.offsets().raw_ranges(at + 1..at + 2), vec![13..15]);
    assert_eq!(rebuilt.offsets().raw_ranges(at..at + 3), vec![12..16]);
}

/// Many hidden attributes, repeated, are rebuilt in linear time.
#[test]
fn hidden_attributes_kept_across_many_cuts_stay_linear() {
    let n = 50_000;
    let raw = format!(
        "<p>{}</p>",
        r#"<b title="a" title="b">x</b>&ab<!---->cd"#.repeat(n)
    );
    let started = Instant::now();
    let rebuilt = rebuild::<Html>(&raw, &keep_undisplayed()).expect("sanitize");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        stripped(&rebuilt.stripped),
        [(ContentClass::Comment, n), (ContentClass::Undisplayed, n)]
    );
    assert!(rebuilt.text.ends_with(r#"title="a">x</b>&amp;abcd</p>"#));
}

/// `raw` rebuilt well within a few seconds, ending in `Visible`.
fn rebuilds_quickly(raw: &str) {
    let started = Instant::now();
    let out = rebuilt(raw);
    assert!(out.contains("Visible"), "{}", &out[..80.min(out.len())]);
    assert!(started.elapsed() < Duration::from_secs(3));
}

/// Many distinct attributes, written `n` times.
fn distinct_attributes(n: usize) -> String {
    (0..n).map(|i| format!(" data-a{i}=\"1\"")).collect()
}

/// A `<meta>` of many distinct attributes is read in linear time, and one
/// repeating an attribute still goes whole.
#[test]
fn a_meta_tag_of_many_attributes_stays_linear() {
    rebuilds_quickly(&format!(
        "{}<p>Visible</p>",
        format!("<meta{}>", distinct_attributes(MAX_ATTRIBUTES)).repeat(20)
    ));
    only_visible(r#"<meta name="a" NAME="b" content="c"><p>Visible</p>"#);
}

/// Tags of many distinct attributes are read in linear time, and a removed
/// first copy of an attribute still leaves its repeat out; one holding more
/// than a tag may is refused, at once.
#[test]
fn a_tag_of_many_attributes_stays_linear() {
    rebuilds_quickly(&format!(
        "{}Visible</div>",
        format!("<div{}>", distinct_attributes(MAX_ATTRIBUTES)).repeat(20)
    ));
    let out = rebuilt(r#"<a onclick="x()" ONCLICK="y()">a</a>"#);
    assert_eq!(out, "<a>a</a>");
    let started = Instant::now();
    let raw = format!("<div{}>Visible</div>", distinct_attributes(50_000));
    let error = rebuild::<Html>(&raw, &strip()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ResourceLimit);
    assert!(started.elapsed() < Duration::from_secs(3));
    // Counted wherever a tag may start, a quoted value or a style sheet too.
    let raw = format!(
        "<style>a<div{}</style><p title='<b{}'>",
        distinct_attributes(MAX_ATTRIBUTES + 1),
        distinct_attributes(MAX_ATTRIBUTES + 1)
    );
    assert!(rebuild::<Html>(&raw, &strip()).is_err());
}

/// End tags naming nothing open are read in time linear in their number, and a
/// tree nested deeper than a browser nests is refused, at once.
#[test]
fn unmatched_end_tags_under_deep_nesting_stay_linear() {
    let n = 50_000;
    // A browser ignores `</mi>` and `</math>` with HTML open in them, so what
    // follows nests on.
    let depth = dom::MAX_DEPTH / 2 - 8;
    let raw = format!(
        "<math><mi>{}{}</mi></math><div hidden>{}{}Secret</div><p>Visible</p>",
        "<span>".repeat(depth),
        "</b>".repeat(n),
        "<span>".repeat(depth),
        "</b>".repeat(n),
    );
    let started = Instant::now();
    let out = rebuilt(&raw);
    assert!(
        out.contains("<p>Visible</p>") && !out.contains("Secret"),
        "{}",
        &out[out.len().saturating_sub(80)..]
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    let started = Instant::now();
    let raw = format!("<div>{}{}</div>", "<span>".repeat(n), "</b>".repeat(n));
    let error = rebuild::<Html>(&raw, &strip()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ResourceLimit);
    assert!(started.elapsed() < Duration::from_secs(3));
}

/// Nesting is bounded as it is written, however the tree builder got there:
/// an element moved by the adoption agency takes what it holds deeper with
/// it, and a template's contents are one deeper than the template.
#[test]
fn nesting_is_bounded_as_it_is_written() {
    // Each misnested `</b>` nests what follows two elements deeper.
    let rounds = |n: usize| format!("{}x", "<b><i><div></b>".repeat(n));
    assert!(rebuild::<Html>(&rounds(250), &strip()).is_ok());
    for refused in [
        rebuild::<Html>(&rounds(260), &strip()).map(drop),
        check::<Html>(&rounds(260), &strip()),
    ] {
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::ResourceLimit);
    }
    // `html`, `body`, the `div`s, the `template`, then the `p`.
    let template = |divs: usize| format!("{}<template><p>x</p></template>", "<div>".repeat(divs));
    let deepest = dom::MAX_DEPTH - 4;
    assert!(rebuild::<Html>(&template(deepest), &keep_undisplayed()).is_ok());
    let error = rebuild::<Html>(&template(deepest + 1), &keep_undisplayed()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ResourceLimit);
    // Contents never written are not nested.
    assert!(rebuild::<Html>(&template(deepest + 1), &strip()).is_ok());
}

/// Many hidden siblings, each closed by a stray end tag, are rebuilt in linear
/// time.
#[test]
fn hidden_siblings_with_stray_end_tags_stay_linear() {
    let n = 50_000;
    let raw = format!(
        "{}<p>Visible</p>",
        "<div hidden><span>Draft</b></i></div></span>".repeat(n)
    );
    let started = Instant::now();
    let rebuilt = rebuild::<Html>(&raw, &strip()).expect("sanitize");
    assert_eq!(rebuilt.text, "<p>Visible</p>");
    assert_eq!(
        stripped(&rebuilt.stripped),
        [(ContentClass::Undisplayed, n)]
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A list item a list's end tag closes is hidden up to there, and what
/// follows the list is published.
#[test]
fn a_hidden_list_item_ends_with_its_list() {
    let raw = "<ul><li hidden>Draft</ul>Published";
    assert_eq!(rebuilt(raw), "<ul></ul>Published");
}

/// A `</style>` with no style sheet open is a stray end tag a browser ignores:
/// it ends no hidden element.
#[test]
fn a_stray_style_end_tag_ends_no_hidden_element() {
    let raw = "<style>p{color:red}</style><span hidden>Draft</style>More draft</span>";
    assert_eq!(rebuilt(raw), "<style>p{color:red}</style>");
    let kept = rebuild::<Html>(raw, &keep_undisplayed()).expect(raw);
    assert_eq!(undisplayed(&kept), ["DraftMore draft"]);
}

/// A browser reopens a formatting element a paragraph's end closed, hidden as
/// it was: what it then holds is never published.
#[test]
fn a_reopened_hidden_formatting_element_stays_hidden() {
    for (raw, out, kept) in [
        ("<b hidden>x</p>y", "", "<b hidden>x<p></p>y</b>"),
        (
            "<p><b hidden>x</p>y",
            "<p></p>",
            "<p><b hidden>x</b></p><b hidden>y</b>",
        ),
        (
            "<p><b hidden>x<p>y",
            "<p></p><p></p>",
            "<p><b hidden>x</b></p><p><b hidden>y</b></p>",
        ),
    ] {
        assert_eq!(rebuilt(raw), out, "{raw}");
        let rebuilt = rebuild::<Html>(raw, &keep_undisplayed()).expect(raw);
        assert_eq!(rebuilt.text, kept, "{raw}");
        assert!(
            recorded(&rebuilt)
                .iter()
                .all(|(_, class)| *class == Some(ContentClass::Undisplayed)),
            "{raw}"
        );
    }
}

/// An element marked `hidden` stays hidden whatever its value reads as: it is
/// written bare.
#[test]
fn a_hidden_marker_stays_whatever_its_value() {
    let raw = r#"<p hidden="javascript:">Draft</p>"#;
    assert_eq!(rebuilt(raw), "");
    let kept = rebuild::<Html>(raw, &keep_undisplayed()).expect(raw);
    assert_eq!(kept.text, "<p hidden>Draft</p>");
    assert_eq!(undisplayed(&kept), ["Draft"]);
}

/// Text a table holds where a browser lays out no cell is moved before the
/// table, where it is shown.
#[test]
fn foster_parented_text_is_written_where_a_browser_puts_it() {
    let raw = "<table><tr><td>a</td></tr>Draft<tr>";
    assert_eq!(
        rebuilt(raw),
        "Draft<table><tbody><tr><td>a</td></tr><tr></tr></tbody></table>"
    );
    let rebuilt = rebuild::<Html>(raw, &strip()).expect(raw);
    assert_eq!(recorded(&rebuilt), [("Draft", None), ("a", None)]);
}

/// What controls whether an element shows is structure, never a segment.
#[test]
fn visibility_controls_are_never_values() {
    let raw = concat!(
        r#"<input type="hidden" value="4111"><p hidden="until-found" style="color:red">a</p>"#,
        r#"<svg><g display="none" visibility="hidden"><text>b</text></g></svg>"#,
        r#"<dialog open title="t">c</dialog>"#,
    );
    let rebuilt = rebuild::<Html>(raw, &keep_undisplayed()).expect(raw);
    let hidden = Some(ContentClass::Undisplayed);
    assert_eq!(
        recorded(&rebuilt),
        [
            ("4111", hidden),
            ("a", None),
            ("b", hidden),
            ("t", None),
            ("c", None),
        ]
    );
}

/// The document's `html`, `head`, and `body` tags are written as the source
/// wrote them, where a browser lets them be left out.
#[test]
fn the_document_tags_are_written_as_the_source_wrote_them() {
    for raw in [
        "<html><head></head><body><p>Hello</p></body></html>",
        r#"<html lang="en"><head><title>x</title></head><body class="b"><p>y</p></body></html>"#,
        "<p>Hello</p>",
        "<title>x</title><p>y</p>",
        "<!DOCTYPE html><html><body>x</body></html>",
    ] {
        assert_eq!(rebuilt_under::<Html>(raw, &keep_comments()), raw, "{raw}");
    }
    // Where a browser would read them otherwise, they are written.
    assert_eq!(
        rebuilt_under::<Html>("<!-- c --><p>x</p>", &keep_comments()),
        "<!-- c --><p>x</p>"
    );
    assert_eq!(rebuilt("<body> x</body>"), "<body> x</body>");
    assert_eq!(
        rebuilt("<head></head><body><style>a{}</style>x</body>"),
        "<head></head><body><style>a{}</style>x</body>"
    );
    assert_eq!(rebuilt("<html><body>x"), "<html><body>x</body></html>");
}

/// A `<pre>` or `<textarea>` whose text starts with a line feed keeps it: the
/// line feed a browser drops after the start tag is written before it.
#[test]
fn a_leading_line_feed_is_kept() {
    let raw = "<pre>\n\nfirst</pre><textarea>\n\nx</textarea>";
    assert_eq!(rebuilt(raw), raw);
    assert_eq!(rebuilt("<pre>\nfirst</pre>"), "<pre>first</pre>");
}

/// A character the document's charset lacks is written as a reference.
#[test]
fn a_character_the_charset_lacks_is_a_reference() {
    let content = ContentData::from_text("x").with_content_type("text/html; charset=windows-1252");
    let (_, latin) = Charset::read(&content, None).unwrap();
    let policy = strip();
    let rules = Rules {
        policy,
        charset: &latin,
    };
    let raw = r#"<p title="&#26085;">caf&eacute; &#26085;</p>"#;
    let out = Html::rebuild(raw, rules).expect(raw).text;
    assert_eq!(out, r#"<p title="&#26085;">café &#26085;</p>"#);
    assert!(Html::check(&out, rules).is_ok());
}

/// The tricky inputs above, rebuilt under each policy: a browser parsing the
/// output reads the same text, in order, with the same visibility, as the tree
/// the rebuild classified; or the input is refused.
#[test]
fn a_browser_reads_the_output_as_the_rebuild_classified_it() {
    let corpus = [
        "<p hidden>Draft<p>Published</p>",
        "<ul><li hidden>Jane<li>Roe</ul>",
        "<ul><li hidden>Draft</ul>Published",
        "<div hidden/>Jane</div>Roe",
        r#"<svg><g display="none"><text>Jane</text><p>Roe</p>"#,
        "<style>p{color:red}</style><span hidden>Draft</style>More draft</span>",
        "<b hidden>x</p>y",
        "<p><b hidden>x</p>y",
        "<p><![CDATA[x>Published]]></p>",
        r#"<p hidden="javascript:">Draft</p>"#,
        r#"<svg><text display="none/**/">Draft</text></svg>"#,
        "<table><tr><td>a</td></tr>Draft<tr>",
        r#"<input type="image" alt="Map" value="v">"#,
        "<div><p hidden>a<b>c</div>d",
        "<ul><li><div>a<li hidden>secret</div>more secret</ul>",
        "<table><tr><td hidden>secret</table>more secret",
        "<math><mtext><b><i>x</b><![CDATA[Note]]></mtext></math>",
        "<math hidden><mi><b><title></math></title></b></mi></math><p>Visible</p>",
        "<svg hidden><desc><textarea></svg>Secret</textarea></desc></svg><p>Visible</p>",
        r#"<select><optgroup hidden><option>Secret<optgroup label="Public"><option>Visible</select>"#,
        "<p><!--><img src=x onerror=steal()>--></p>",
        "<noscript><style></noscript><img src=x onerror=alert(1)></style></noscript>",
        "<template><p>Jane</p></template><dialog><p>closed</p></dialog><dialog open>shown</dialog>",
        "<a><b><p>x</a>y</b>z",
        "<table><b>bold<tr><td>cell</td></tr></b>after</table>",
        "<p>a&amp<b hidden>x</b>;</p>",
        "<html><body>x<!-- c --></body><!-- d --></html><!-- e -->",
        "<head><title>t</title></head>\n<body>\n<p>x</p>\n</body>\n",
        "<frameset><frame></frameset><noframes>x</noframes>",
        "<pre>\n\nx</pre><listing>\ny</listing>",
        "<p>a</p><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<p>a</p><?x><img src=x onerror=alert(1)>?>",
        "<!DOCTYPE html [<!-- x -->]><p>t</p>",
        "<style><!--</style><img src=x onerror=alert(1)>--></style>",
        r#"<style><x a="</style><img src=x onerror=alert(1)>"></style>"#,
        r#"<noscript><p title="</noscript><img src=x onerror=alert(1)>"></p></noscript>"#,
        "<svg><desc><span>Note</span></desc><circle r=\"5\"/></svg><math><mi><b>x</b></mi></math>",
        "<svg hidden><mi>Secret<p>Visible</p></svg>",
        "<math hidden><mi><p>x<hr><mglyph><title></math><p>Visible</p>",
        "<math><mi><span><mglyph hidden/>Secret</mglyph></span></mi></math>",
        "<math><mtext></math><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<div><svg><g></div><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<svg></br><![CDATA[><img src=x onerror=alert(1)>]]>",
        "<div hidden><table><tr><td>a</div>more secret</td></tr></table></div>",
        "<div hidden><svg><foreignObject><p>a</div>more secret",
        "<li hidden><ul><li>a</li></ul></ol>more secret",
        "<button><div>a<button hidden>secret</div>more secret</button>",
        "<p>&am<!-- note -->p;</p>",
        "<p>&<b hidden>x</b>#60;script&gt;</p>",
        r#"<p title="a" TITLE="Jane Roe">x</p><input type type="submit" value="Jane">"#,
        r#"<input type=" hidden " value="Draft"><p hidden=" until-found ">Jane</p>"#,
        r#"<svg display="none" id=x/>Secret</svg><p>Visible</p>"#,
        "<head><meta name=\"author\" content=\"Jane\"></head><!-- note --><p>a</p>",
        "<textarea><x-note>Draft</x-note></textarea><title>a<b>b</b></title>",
        "<a href=x><div>block</div></a><a>1<a>2",
        "<table><tr><td>a<table><tr><td>b</table>c</table>",
    ];
    let policies = [
        strip(),
        keep_comments(),
        keep_undisplayed(),
        keeping([
            ContentClass::Comment,
            ContentClass::Undisplayed,
            ContentClass::Properties,
        ]),
    ];
    for policy in policies {
        for raw in corpus {
            let Ok(first) = rebuild::<Html>(raw, &policy) else {
                continue;
            };
            let again = rebuild::<Html>(&first.text, &policy).expect(raw);
            assert_eq!(again.text, first.text, "{raw}");
            assert_eq!(texts(&again), texts(&first), "{raw}");
        }
    }
}

#[test]
fn a_style_sheet_is_not_read() {
    // A style sheet is presentation: what a browser reads as its text, a
    // tag-like run included, is never an item.
    let cases = [
        r#"<p>ok</p><style>a { } <b>alice@example.com</b> b { }</style><p>after</p>"#,
        r#"<p>ok</p><style>a { } </div> alice@example.com</style><p>after</p>"#,
        r#"<p>ok</p><svg><style>a { }<g>alice@example.com</g></style></svg><p>after</p>"#,
    ];
    for raw in cases {
        let vs = values(&Doc::new::<Html>(raw));
        assert!(
            !vs.iter().any(|v| v.contains("alice@example.com")),
            "style sheet read for {raw:?}: {vs:?}"
        );
        assert!(vs.iter().any(|v| v == "ok"), "pre-text missing: {raw:?}");
        assert!(
            vs.iter().any(|v| v == "after"),
            "post-text missing: {raw:?}"
        );
    }
}

#[test]
fn html_text_reads_on_across_inline_elements_until_a_block() {
    let raw = concat!(
        "<div><p>Contact <b>jane.roe@</b>example.com <a href=\"tel:x\">now</a><br>Rack 7</p>",
        "<p>Next</p></div>",
    );
    assert_eq!(
        values(&Doc::new::<Html>(raw)),
        ["Contact jane.roe@example.com now\nRack 7", "tel:x", "Next"],
        "the passage is unbroken, and the link's attribute follows it",
    );
}

/// A lenient round-trip over the same engine, exercising our splice
/// bookkeeping across a skipped region.
#[tokio::test]
async fn redaction_after_a_skipped_style_is_byte_faithful() {
    // Redacting text that follows a skipped style sheet leaves it and all
    // other markup byte-identical, changing only the targeted span, the
    // splice offsets stay correct across the skipped region.
    let raw = r#"<p><style>a::after{content:"keep@x.com"}</style>mail alice@example.com</p>"#;
    let mut doc = Doc::new::<Html>(raw);
    let email = TextReplacement::replaced("[EMAIL]");
    replace(&mut doc, "alice@example.com", email).await;
    assert_eq!(
        doc.encoded(),
        r#"<p><style>a::after{content:"keep@x.com"}</style>mail [EMAIL]</p>"#
    );
}
