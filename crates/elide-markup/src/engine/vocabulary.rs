//! [`HtmlVocabulary`]: the HTML names the sanitizer and the parser read alike.
//!
//! The rebuild decides by it what is never displayed, the parser what text is
//! a form field's or alternative text; neither keeps a list of its own.

use elide_core::content::{ContentClass, EffectiveContentPolicy};

use super::tag::{HtmlAttribute, attribute_keyword};

/// The vocabulary an element is read in: HTML, or the SVG or MathML a document
/// embeds with an `<svg>` or `<math>` element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Space {
    Html,
    Svg,
    Math,
}

/// Whether a browser displays content, and whether it may be kept if not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visibility {
    /// Displayed.
    Shown,
    /// Never displayed: kept when the policy keeps [`Undisplayed`] content.
    ///
    /// [`Undisplayed`]: ContentClass::Undisplayed
    Hidden,
    /// Never displayed, and never kept: a browser reads what is inside it
    /// otherwise than a rebuild would write it.
    HiddenNeverKept,
}

impl Visibility {
    /// Whether content so displayed is kept under `policy`.
    pub(crate) fn kept(self, policy: EffectiveContentPolicy) -> bool {
        match self {
            Self::Shown => true,
            Self::Hidden => policy.keeps(ContentClass::Undisplayed),
            Self::HiddenNeverKept => false,
        }
    }
}

/// The names HTML gives its elements and attributes, as the engine reads them.
///
/// Names are lowercased, as a browser matches them in an HTML document.
#[derive(Debug)]
pub(crate) struct HtmlVocabulary {
    /// Elements with no content and no end tag (`<input>`, `<br>`): one never
    /// encloses the text after it, and leaving one out leaves out its tag
    /// alone.
    void_elements: &'static [&'static str],
    /// Block-level elements: each ends a passage, and its text children form
    /// one sibling-hint group, so a label and a value in separate passages of
    /// one block (`<td>Card number<p>4111…</p></td>`) still surface to a boost.
    block_elements: &'static [&'static str],
    /// Elements that end a passage besides the blocks: text does not read
    /// across the document structure, a form control, or embedded content, so
    /// `<title>Jane</title>…<body>Roe` or two `<option>`s never join.
    passage_bounds: &'static [&'static str],
    /// Elements whose body is not scanned: a `<style>` sheet is presentation.
    skip_body_elements: &'static [&'static str],
    /// The form controls whose text and `value` are a field's value.
    form_fields: &'static [&'static str],
    /// Attributes assistive technology presents in place of content.
    alt_text: &'static [&'static str],
    /// The `type`s of an `<input>` that is a button, whose `value` is the label
    /// it shows rather than data entered.
    button_types: &'static [&'static str],
    /// HTML elements never displayed, whatever their attributes.
    undisplayed: &'static [&'static str],
    /// MathML elements that never show: a phantom only takes up its room, and
    /// an annotation describes the expression for software.
    math_undisplayed: &'static [&'static str],
    /// MathML elements never shown and never kept: an `annotation-xml`, which
    /// a browser reads as HTML or SVG by its encoding.
    math_never_kept: &'static [&'static str],
}

/// The HTML vocabulary.
pub(crate) static HTML: HtmlVocabulary = HtmlVocabulary {
    void_elements: &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ],
    block_elements: &[
        "address",
        "article",
        "aside",
        "blockquote",
        "caption",
        "dd",
        "div",
        "dl",
        "dt",
        "figcaption",
        "footer",
        "form",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "li",
        "main",
        "nav",
        "ol",
        "p",
        "pre",
        "section",
        "table",
        "td",
        "th",
        "tr",
        "ul",
    ],
    passage_bounds: &[
        "audio", "body", "button", "canvas", "details", "embed", "fieldset", "figure", "frame",
        "frameset", "head", "hr", "html", "iframe", "input", "legend", "menu", "meter", "noscript",
        "object", "optgroup", "option", "output", "picture", "progress", "select", "summary",
        "svg", "tbody", "template", "textarea", "tfoot", "thead", "title", "video",
    ],
    skip_body_elements: &["style"],
    form_fields: &["input", "option", "textarea"],
    alt_text: &["alt", "aria-description", "aria-label"],
    button_types: &["button", "image", "reset", "submit"],
    undisplayed: &["template"],
    math_undisplayed: &["annotation", "mphantom"],
    math_never_kept: &["annotation-xml"],
};

impl HtmlVocabulary {
    /// Whether `name` is a void element, which encloses nothing.
    pub(crate) fn is_void(&self, name: &str) -> bool {
        self.void_elements.contains(&name)
    }

    /// Whether `name` is a block element that bounds a sibling-hint group.
    pub(crate) fn is_block(&self, name: &str) -> bool {
        self.block_elements.contains(&name)
    }

    /// Whether `name` is an element whose body is not scanned.
    pub(crate) fn skips_body(&self, name: &str) -> bool {
        self.skip_body_elements.contains(&name)
    }

    /// Whether the element `name` ends the passage before it.
    pub(crate) fn bounds_passage(&self, name: &str) -> bool {
        self.is_block(name) || self.skips_body(name) || self.passage_bounds.contains(&name)
    }

    /// What the text right inside the element `name` is, when it is not the
    /// body: a form field's value.
    pub(crate) fn text_class(&self, name: &str) -> Option<ContentClass> {
        self.form_fields
            .contains(&name)
            .then_some(ContentClass::FormField)
    }

    /// What the value of the attribute `key` (as written) of the element
    /// `name`, an `<input>` of `input_type`, is when it is not the body:
    /// alternative text, or a form field's value. The `value` of an `<input>`
    /// that is a button is the label it shows, the body.
    pub(crate) fn attribute_class(
        &self,
        name: &str,
        key: &str,
        input_type: Option<&str>,
    ) -> Option<ContentClass> {
        if self
            .alt_text
            .iter()
            .any(|alt| key.eq_ignore_ascii_case(alt))
        {
            return Some(ContentClass::AltText);
        }
        let button = input_type.is_some_and(|kind| self.button_types.contains(&kind));
        if key.eq_ignore_ascii_case("value") && !button {
            self.text_class(name)
        } else {
            None
        }
    }

    /// Whether a browser displays the element `name` read in `space`, with
    /// `attributes` as written, and anything inside it.
    ///
    /// Never displayed are an element marked `hidden` (one only hidden until
    /// found shows), a `<template>`, a closed `<dialog>`, a hidden `<input>`,
    /// SVG whose `display` is `none`, and the MathML that never shows.
    pub(crate) fn visibility(
        &self,
        space: Space,
        name: &str,
        attributes: &[HtmlAttribute<'_>],
    ) -> Visibility {
        let keyword = |key| attribute_keyword(attributes, key);
        let hidden = keyword("hidden").is_some_and(|hidden| hidden != "until-found")
            || match space {
                Space::Html => match name {
                    // A dialog shows only once opened by script, which never
                    // runs.
                    "dialog" => keyword("open").is_none(),
                    "input" => keyword("type").as_deref() == Some("hidden"),
                    // The root of SVG is read in SVG, where `display` is a
                    // property.
                    "svg" => undisplayed_svg(attributes),
                    _ => self.undisplayed.contains(&name),
                },
                Space::Svg => undisplayed_svg(attributes),
                Space::Math => self.math_undisplayed.contains(&name),
            };
        if space == Space::Math && self.math_never_kept.contains(&name) {
            Visibility::HiddenNeverKept
        } else if hidden {
            Visibility::Hidden
        } else {
            Visibility::Shown
        }
    }
}

/// Whether an SVG element with `attributes` is not displayed: its `display`
/// property, read as CSS, is `none`.
fn undisplayed_svg(attributes: &[HtmlAttribute<'_>]) -> bool {
    attribute_keyword(attributes, "display").is_some_and(|display| display.trim() == "none")
}
