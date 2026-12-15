//! [`Xml`]: strict, well-formed XML as a dialect of the markup engine.

use elide_codec::FormatId;
use elide_core::Result;
use elide_core::content::ContentClass;

use super::rebuild::written;
use crate::engine::charset::{Declaration, xml_declaration};
use crate::engine::output::{Mode, Output};
use crate::engine::reading::Reading;
use crate::engine::{Dialect, Rules};
use crate::references::CharacterReferences;

/// The XML dialect.
pub(super) struct Xml;

impl Dialect for Xml {
    const CONTENT_TYPES: &'static [&'static str] = &["application/xml", "text/xml"];
    const EXTENSIONS: &'static [&'static str] = &["xml"];
    const FORMAT_ID: FormatId = FormatId::new("elide.text.xml");
    /// Every element bounds a passage, and a document surfaces its comments.
    const READING: Reading = Reading {
        inline: false,
        blocks: &[],
        bounds: &[],
        line_break: None,
        surfaces: &[ContentClass::Comment],
    };
    const REFERENCES: CharacterReferences = CharacterReferences::Xml;

    fn declaration(text: &[u8]) -> Option<Declaration> {
        xml_declaration(text)
    }

    fn write(text: &str, rules: Rules<'_>, mode: Mode) -> Result<Output> {
        written(text, rules, mode)
    }
}
