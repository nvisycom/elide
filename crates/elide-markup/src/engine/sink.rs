//! [`MarkupSink`]: the growing item stream, with its engine-space offset kept
//! in step.

use elide_codec::extract::{ExtractedItem, Passage};
use elide_core::content::ContentClass;
use elide_core::entity::LabelRef;
use elide_core::modality::ResolvedHint;
use elide_core::modality::text::Text;

use super::address::{MarkupItem, MarkupSpan};

/// The growing item stream: the extracted items and the running engine-space
/// offset (the cumulative length of their values). [`push`] keeps the two in
/// step, every item advances the offset by its own length, so the offset a
/// chunk carries can never drift from the stream it indexes.
///
/// [`push`]: Self::push
pub(crate) struct MarkupSink {
    items: Vec<MarkupItem>,
    offset: usize,
}

impl MarkupSink {
    pub(crate) fn new() -> Self {
        Self {
            items: Vec::new(),
            offset: 0,
        }
    }

    /// The current engine-space offset (where the next item's value begins).
    pub(crate) fn offset(&self) -> usize {
        self.offset
    }

    /// Append an item for the value read at `address`, of `class` when it is
    /// not the body, joining the passage before it as `passage` says, and
    /// advance the offset by the value's length. Returns the new item's index.
    pub(crate) fn push(
        &mut self,
        address: MarkupSpan,
        passage: Passage,
        class: Option<ContentClass>,
    ) -> usize {
        let value = address.read.clone();
        self.offset += value.len();
        let index = self.items.len();
        let mut item = ExtractedItem::new(address, value);
        item.passage = passage;
        item.class = class;
        self.items.push(item);
        index
    }

    /// Label the item at `index` with what its whole value is.
    pub(crate) fn label(&mut self, index: usize, label: LabelRef) {
        self.items[index].label = Some(label);
    }

    /// Append `hint` to the hints of the item at `index`.
    pub(crate) fn hint(&mut self, index: usize, hint: ResolvedHint<Text>) {
        self.items[index].hints.push(hint);
    }

    /// The finished item stream.
    pub(crate) fn into_items(self) -> Vec<MarkupItem> {
        self.items
    }
}
