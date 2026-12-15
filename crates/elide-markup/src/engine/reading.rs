//! [`Reading`]: how the markup engine groups a dialect's text into passages.

use elide_core::content::ContentClass;

/// How the markup engine reads a dialect: which elements bound a passage, and
/// what a document surfaces besides its body.
///
/// The same item builder serves every dialect, each fed the balanced markup
/// its rebuild wrote; this is all that differs between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reading {
    /// Whether text reads on across the elements outside `blocks` and
    /// `bounds` as one passage (HTML's inline elements). Off, every element
    /// bounds a passage (XML).
    pub(crate) inline: bool,
    /// The block elements, sorted: each bounds a passage, and its text children
    /// form one sibling-hint group.
    pub(crate) blocks: &'static [&'static str],
    /// The elements besides the blocks that bound a passage, sorted.
    pub(crate) bounds: &'static [&'static str],
    /// The element read as a line break inside its passage, if any.
    pub(crate) line_break: Option<&'static str>,
    /// What a document surfaces besides its body.
    pub(crate) surfaces: &'static [ContentClass],
}

impl Reading {
    /// Whether `name` is a block element that bounds a sibling-hint group.
    pub(crate) fn is_block(&self, name: &str) -> bool {
        self.blocks.binary_search(&name).is_ok()
    }

    /// Whether the element `name` ends the passage before it.
    pub(crate) fn bounds_passage(&self, name: &str) -> bool {
        !self.inline || self.is_block(name) || self.bounds.binary_search(&name).is_ok()
    }

    /// Whether the element `name` is a line break inside its passage.
    pub(crate) fn is_line_break(&self, name: &str) -> bool {
        self.line_break == Some(name)
    }
}
