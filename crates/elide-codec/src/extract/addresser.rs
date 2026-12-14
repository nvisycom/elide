//! [`SourceAddresser<A>`]: the address-specific decoded↔raw mapping for an item
//! stream.

use std::ops::Range;

use elide_core::modality::text::SourceRef;

use super::{ExtractedItem, ItemEdit, OffsetMap};

/// The address-specific decoded↔raw mapping for an item stream.
///
/// A format supplies one for its [`Address`] type so a finding in decoded
/// coordinates can carry its exact raw source range(s) ([`source_span`]), and a
/// caller holding only raw coordinates can locate the item to edit
/// ([`locate_source`]). The default addresses nothing (empty / `None`), for a
/// stream whose address carries no source pre-image.
///
/// Both directions work in an item's value **as read**, the value its address
/// was built from, never `item.value`, which a redaction rewrites. The stream
/// translates between the two: a range of what a redaction wrote maps onto all
/// it replaced, and a range of what it replaced onto all it wrote.
///
/// Owned by an [`ExtractStream`]; it is stateless (the item stream is passed
/// in).
///
/// [`Address`]: ExtractedItem::address
/// [`source_span`]: Self::source_span
/// [`locate_source`]: Self::locate_source
/// [`ExtractStream`]: super::ExtractStream
pub trait SourceAddresser<A>: Send + Sync {
    /// The exact raw source byte range(s) that `local` (a byte range within
    /// `item`'s decoded value as read) came from.
    ///
    /// Usually one range, but a decoded range that crosses an entity
    /// substitution (a DOCX `&amp;`) maps back to several non-contiguous raw
    /// runs, so the return is a `Vec`. Empty means there is no exact source
    /// pre-image to offer, the default. The markup addresser returns 0-or-1
    /// (the value *is* the raw slice, an offset add); the OOXML addresser
    /// returns 1-or-more via its per-block offset map.
    fn source_span(&self, _item: &ExtractedItem<A>, _local: Range<usize>) -> Vec<SourceRef> {
        Vec::new()
    }

    /// Reverse of [`source_span`]: locate the items and the byte ranges of
    /// their decoded values as read that the raw `source` references address.
    ///
    /// This is what lets a redaction target a span the caller has only in raw
    /// source coordinates, e.g. an entity a review layer added by selecting
    /// text in a container part, which it can express as part byte spans but
    /// not as a decoded-stream offset. `source` is the entity's whole
    /// [`SourceRef`] list; each reference must lie within one item. Returns one
    /// [`ItemEdit`] per reference, the decoded range it covers, or none when a
    /// reference resolves to no item (or the addresser does not address items
    /// by source span, the default). The stream joins them into one span,
    /// refusing references that text separates, and redacts it as it would a
    /// decoded range.
    ///
    /// [`source_span`]: Self::source_span
    /// [`SourceRef`]: elide_core::modality::text::TextLocation::source
    fn locate_source(&self, _items: &[ExtractedItem<A>], _source: &[SourceRef]) -> Vec<ItemEdit> {
        Vec::new()
    }

    /// The raw source references `reference` addresses: a range of the source
    /// the items were parsed from, where a format places a hint (the key or
    /// element name that labels a value). By default that source is the raw
    /// one, and `reference` is returned as it is.
    fn in_source(&self, reference: SourceRef) -> Vec<SourceRef> {
        vec![reference]
    }
}

/// The [`SourceAddresser`] of items with no source pre-image to offer.
///
/// These are named fields a format writes back by their key (document
/// properties, EXIF tags), whose locations are their decoded spans alone.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unaddressed;

impl<A> SourceAddresser<A> for Unaddressed {}

/// A [`SourceAddresser`] over text read from bytes in another charset.
///
/// What `inner` addresses in the text is mapped onto the bytes through
/// `offsets` ([`Charset::offsets`]). A reference into the bytes must cover
/// whole characters: one taking only part of a character's bytes addresses
/// nothing.
///
/// [`Charset::offsets`]: crate::content::Charset::offsets
pub struct ReadFrom<S> {
    /// What addresses the text.
    inner: S,
    /// The map from the text onto the bytes it was read from.
    offsets: OffsetMap,
}

impl<S> ReadFrom<S> {
    /// `inner`, its text read from the bytes `offsets` maps it onto.
    pub fn new(inner: S, offsets: OffsetMap) -> Self {
        Self { inner, offsets }
    }

    /// The bytes `reference`, into the text, was read from, with the
    /// reference's other fields kept.
    fn in_bytes(&self, reference: SourceRef) -> impl Iterator<Item = SourceRef> {
        self.offsets
            .raw_ranges(reference.range.clone())
            .into_iter()
            .map(move |range| SourceRef {
                range,
                ..reference.clone()
            })
    }

    /// The range of the text `reference` covers, with the reference's other
    /// fields kept: `None` for one covering part of a character's bytes, or
    /// none of the text.
    fn in_text(&self, reference: &SourceRef) -> Option<SourceRef> {
        Some(SourceRef {
            range: self.offsets.whole(reference.range.clone())?,
            ..reference.clone()
        })
    }
}

impl<A, S: SourceAddresser<A>> SourceAddresser<A> for ReadFrom<S> {
    fn source_span(&self, item: &ExtractedItem<A>, local: Range<usize>) -> Vec<SourceRef> {
        self.inner
            .source_span(item, local)
            .into_iter()
            .flat_map(|reference| self.in_bytes(reference))
            .collect()
    }

    /// Each reference is taken to the text it covers, or none resolves.
    fn locate_source(&self, items: &[ExtractedItem<A>], source: &[SourceRef]) -> Vec<ItemEdit> {
        source
            .iter()
            .map(|reference| self.in_text(reference))
            .collect::<Option<Vec<_>>>()
            .map(|source| self.inner.locate_source(items, &source))
            .unwrap_or_default()
    }

    fn in_source(&self, reference: SourceRef) -> Vec<SourceRef> {
        self.inner
            .in_source(reference)
            .into_iter()
            .flat_map(|reference| self.in_bytes(reference))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::OffsetRun;

    /// `京` read from two bytes, then `x` from one.
    fn read_from() -> ReadFrom<()> {
        let offsets = OffsetMap::new(vec![
            OffsetRun::entity(0..3, 0..2),
            OffsetRun::identity(3..4, 2..3),
        ]);
        ReadFrom::new((), offsets)
    }

    #[test]
    fn a_reference_covers_whole_characters_or_nothing() {
        let read = read_from();
        let in_text = |range| read.in_text(&SourceRef::new(range)).map(|r| r.range);
        assert_eq!(in_text(0..2), Some(0..3));
        assert_eq!(in_text(0..3), Some(0..4));
        assert_eq!(in_text(2..3), Some(3..4));
        assert_eq!(in_text(1..3), None);
        assert_eq!(in_text(0..1), None);
        assert_eq!(in_text(3..4), None);
    }
}
