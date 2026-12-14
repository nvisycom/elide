//! [`Dialect`] and [`MarkupConfig`]: how the markup engine reads a document.

use elide_core::content::ContentClass;

use super::vocabulary::HtmlVocabulary;
use crate::references::CharacterReferences;

/// The markup dialect a document is read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// Well-formed XML, kept as parsed.
    Xml,
    /// HTML, read leniently and rebuilt from what renders.
    Html,
}

/// How the markup engine reads a document.
///
/// The same byte-span tokenize-and-splice engine serves both XML and HTML. XML
/// is well-formed; HTML in the wild is not, it has void elements with no close
/// (`<br>`, `<img>`), stray end tags, and bare `&` that is not an entity, so
/// HTML relaxes the reader (unmatched ends, dangling `&`, no end-name check).
///
/// The engine knows nothing of `<style>` or "block level": HTML brings its
/// [`HtmlVocabulary`], and XML has none.
#[derive(Debug, Clone, Copy)]
pub(crate) enum MarkupConfig {
    /// Strict, well-formed XML: no leniency, no block grouping, a passage per
    /// text node, every body scanned.
    Xml,
    /// Lenient HTML, read in its vocabulary: text reads on across every
    /// element that does not bound a passage.
    #[cfg_attr(
        not(feature = "html"),
        expect(dead_code, reason = "read by the HTML format")
    )]
    Html(&'static HtmlVocabulary),
}

impl MarkupConfig {
    /// The dialect the document is read in.
    pub(crate) fn dialect(self) -> Dialect {
        match self {
            Self::Xml => Dialect::Xml,
            Self::Html(_) => Dialect::Html,
        }
    }

    /// The HTML vocabulary the document is read in, if HTML.
    pub(crate) fn vocabulary(self) -> Option<&'static HtmlVocabulary> {
        match self {
            Self::Xml => None,
            Self::Html(vocabulary) => Some(vocabulary),
        }
    }

    /// What a document so read surfaces besides its body.
    pub(crate) fn surfaces(self) -> &'static [ContentClass] {
        match self {
            Self::Xml => &[ContentClass::Comment],
            Self::Html(_) => &[
                ContentClass::FormField,
                ContentClass::AltText,
                ContentClass::Properties,
                ContentClass::Comment,
                ContentClass::Undisplayed,
            ],
        }
    }

    /// The rules the dialect reads character references by.
    pub(crate) fn references(self) -> CharacterReferences {
        match self {
            Self::Xml => CharacterReferences::Xml,
            Self::Html(_) => CharacterReferences::Html,
        }
    }

    /// Whether text reads on across the elements outside the blocks as one
    /// passage (HTML's inline elements), with a `<br>` as a line break in it.
    /// Off, every element bounds a passage (XML).
    pub(crate) fn inline_passages(self) -> bool {
        self.vocabulary().is_some()
    }

    /// Whether `name` (lowercased) is a block element that bounds a
    /// sibling-hint group.
    pub(crate) fn is_block(self, name: &str) -> bool {
        self.vocabulary().is_some_and(|html| html.is_block(name))
    }

    /// Whether `name` (lowercased) is a void element, which encloses nothing.
    pub(crate) fn is_void(self, name: &str) -> bool {
        self.vocabulary().is_some_and(|html| html.is_void(name))
    }

    /// Whether `name` (lowercased) is an element whose body text is not
    /// emitted.
    pub(crate) fn skips_body(self, name: &str) -> bool {
        self.vocabulary().is_some_and(|html| html.skips_body(name))
    }

    /// Whether the element `name` (lowercased) ends the passage before it.
    pub(crate) fn bounds_passage(self, name: &str) -> bool {
        self.vocabulary()
            .is_none_or(|html| html.bounds_passage(name))
    }

    /// Whether the element `name` (lowercased) is a line break inside its
    /// passage.
    pub(crate) fn is_line_break(self, name: &str) -> bool {
        self.inline_passages() && name == "br"
    }
}
