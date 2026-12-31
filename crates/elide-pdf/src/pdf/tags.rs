//! What a tagged document says of where its text belongs: the paragraph or
//! table cell each marked-content sequence of a page's content is part of.
//!
//! A tagged PDF's structure tree (14.7) groups the marked content a page draws
//! into elements: paragraphs, headings, list items, table cells. The rebuild
//! reads the tree as it copies a page's content and keeps, for each sequence it
//! writes, the element the sequence's text is part of; the tree itself is not
//! copied. Text is read from the rebuild, so this is how its reading knows
//! which text runs on within one paragraph and which is a table cell of its
//! own.

use std::collections::BTreeMap;

use lopdf::ObjectId;

/// The block a marked-content sequence's text is part of: a paragraph, a
/// heading, a list item's label or body, or a table cell, numbered across the
/// document, and whether it is (or is within) a table cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) id: u32,
    pub(crate) cell: bool,
}

/// The block of each marked-content sequence of each page's content, by the
/// page: the `n`th entry is the `n`th sequence the content begins, `None` where
/// the structure tree places it in no block.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tags {
    pages: BTreeMap<ObjectId, Vec<Option<Block>>>,
}

impl Tags {
    /// Record that the content of the page `page` begins sequences in
    /// `blocks`, in order.
    pub(crate) fn insert(&mut self, page: ObjectId, blocks: Vec<Option<Block>>) {
        if blocks.iter().any(Option::is_some) {
            self.pages.insert(page, blocks);
        }
    }

    /// The block of each sequence the content of `page` begins, in order:
    /// empty for a page of no tagged text.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only the tests read the tags so far")
    )]
    pub(crate) fn page(&self, page: ObjectId) -> &[Option<Block>] {
        self.pages.get(&page).map_or(&[], Vec::as_slice)
    }
}
