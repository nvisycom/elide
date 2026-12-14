//! [`Html`]: HTML parsed as a browser parses it, as a dialect of the markup
//! engine.

use elide_codec::FormatId;
use elide_core::content::ContentClass;
use elide_core::{Error, Result};

use super::scan::{self, MAX_ATTRIBUTES};
use super::{charset, dom, write};
use crate::engine::charset::Declaration;
use crate::engine::output::{Mode, Output, differs_at};
use crate::engine::reading::Reading;
use crate::engine::{Dialect, Rules};
use crate::references::CharacterReferences;

/// The HTML dialect.
pub(super) struct Html;

impl Dialect for Html {
    const CONTENT_TYPES: &'static [&'static str] = &["text/html"];
    const EXTENSIONS: &'static [&'static str] = &["html", "htm"];
    const FORMAT_ID: FormatId = FormatId::new("elide.text.html");
    /// Text reads on across every element that bounds no passage, a `<br>` a
    /// line break in it, and a document surfaces form fields' values,
    /// alternative text, its properties, comments, and content never displayed.
    /// Names are lowercased, as a browser matches them in an HTML document.
    const READING: Reading = Reading {
        inline: true,
        blocks: BLOCK_ELEMENTS,
        bounds: PASSAGE_BOUNDS,
        line_break: Some("br"),
        surfaces: &[
            ContentClass::FormField,
            ContentClass::AltText,
            ContentClass::Properties,
            ContentClass::Comment,
            ContentClass::Undisplayed,
        ],
    };
    const REFERENCES: CharacterReferences = CharacterReferences::Html;

    fn declaration(text: &[u8]) -> Option<Declaration> {
        charset::declaration(text)
    }

    fn prescan(bytes: &[u8]) -> Option<Declaration> {
        charset::prescan(bytes)
    }

    fn write(text: &str, rules: Rules<'_>, mode: Mode) -> Result<Output> {
        if scan::most_attributes(text, MAX_ATTRIBUTES).is_none() {
            return Err(Error::resource_limit(format!(
                "an HTML tag holds more than {MAX_ATTRIBUTES} attributes"
            )));
        }
        write::write(rules, &dom::parse(text)?, mode)
    }

    /// `text` rebuilt under `rules`, checked to be a fixed point: parsed,
    /// decided, and written again, it comes back byte for byte, so a browser
    /// builds from it the tree that was decided on.
    fn rebuild(text: &str, rules: Rules<'_>) -> Result<Output> {
        let out = Self::write(text, rules, Mode::Full)?;
        let again = Self::write(&out.text, rules, Mode::Text)?;
        if again.text != out.text {
            return Err(Error::malformed(format!(
                "a browser would build another tree from the rebuilt HTML: it differs at byte {}",
                differs_at(&out.text, &again.text)
            )));
        }
        Ok(out)
    }
}

/// Block-level elements, sorted: each ends a passage, and its text children
/// form one sibling-hint group, so a label and a value in separate passages of
/// one block (`<td>Card number<p>4111…</p></td>`) still surface to a boost.
const BLOCK_ELEMENTS: &[&str] = &[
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
];

/// Elements that end a passage besides the blocks, sorted: text does not read
/// across the document structure, a form control, embedded content, or a
/// `<style>` sheet, so `<title>Jane</title>…<body>Roe` or two `<option>`s never
/// join.
const PASSAGE_BOUNDS: &[&str] = &[
    "audio", "body", "button", "canvas", "details", "fieldset", "figure", "head", "hr", "html",
    "input", "legend", "menu", "meter", "optgroup", "option", "output", "picture", "progress",
    "select", "style", "summary", "svg", "tbody", "template", "textarea", "tfoot", "thead",
    "title", "video",
];
