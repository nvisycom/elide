//! [`OoxmlAddresser`]: the decoded↔raw source-span map for OOXML text blocks.
//!
//! Blocks are addressed by `(part, span, OffsetMap)` in the package as it
//! ships, and the map is shared by every OOXML codec. A [`SourceRef`] indexes
//! the part as given, so the addresser carries each sanitized part's map back
//! onto it and translates at the boundary: a span read out is carried back
//! onto the bytes it came from, and a reference read in is carried forward
//! onto the bytes that ship. The forward and reverse maps live side by side
//! here so they cannot drift.

use std::ops::Range;

use elide_codec::extract::{ExtractedItem, ItemEdit, OffsetMap, SourceAddresser};
use elide_core::modality::text::SourceRef;

use super::OoxmlAddress;
use crate::opc::sanitize::Origins;

/// Maps an OOXML block's decoded value range to/from its raw source span via
/// the block's [`OffsetMap`], part-tagged, through [`source_span`] and
/// [`locate_source`], each span in the part as given.
#[derive(Debug, Default)]
pub(crate) struct OoxmlAddresser {
    /// Where the bytes of each part the sanitizing changed came from.
    origins: Origins,
}

impl OoxmlAddresser {
    /// An addresser of a package whose parts' bytes came from `origins`.
    pub(crate) fn new(origins: Origins) -> Self {
        Self { origins }
    }
}

impl Origins {
    /// The map of `reference`'s part, when the sanitizing changed it.
    fn of_reference(&self, reference: &SourceRef) -> Option<&OffsetMap> {
        self.of(reference.part.as_deref()?)
    }

    /// `reference`, into a part as it ships, as references into the part as
    /// given: what the part ships at `reference` came from them.
    fn given(&self, reference: SourceRef) -> Vec<SourceRef> {
        let Some(origin) = self.of_reference(&reference) else {
            return vec![reference];
        };
        origin
            .raw_ranges(reference.range.clone())
            .into_iter()
            .map(|range| SourceRef {
                range,
                ..reference.clone()
            })
            .collect()
    }

    /// `reference`, into a part as given, as a reference into the part as it
    /// ships: `None` for one covering only part of what one edit replaced, or
    /// nothing that ships (an attribute the sanitizing removed).
    fn shipped(&self, reference: &SourceRef) -> Option<SourceRef> {
        let Some(origin) = self.of_reference(reference) else {
            return Some(reference.clone());
        };
        Some(SourceRef {
            range: origin.whole(reference.range.clone())?,
            ..reference.clone()
        })
    }
}

impl SourceAddresser<OoxmlAddress> for OoxmlAddresser {
    fn source_span(
        &self,
        item: &ExtractedItem<OoxmlAddress>,
        local: Range<usize>,
    ) -> Vec<SourceRef> {
        source_span(item.address.part.as_str(), &item.address.offsets, local)
            .into_iter()
            .flat_map(|reference| self.origins.given(reference))
            .collect()
    }

    /// Each reference is carried onto the bytes that ship, or none resolves.
    fn locate_source(
        &self,
        items: &[ExtractedItem<OoxmlAddress>],
        source: &[SourceRef],
    ) -> Vec<ItemEdit> {
        source
            .iter()
            .map(|reference| self.origins.shipped(reference))
            .collect::<Option<Vec<_>>>()
            .map(|source| locate_source(items.iter().map(|item| &item.address), &source))
            .unwrap_or_default()
    }

    fn in_source(&self, reference: SourceRef) -> Vec<SourceRef> {
        self.origins.given(reference)
    }
}

/// The raw source range(s), part-tagged, that a decoded-value `local` range in
/// a block at `part` came from, via the block's offset map. The forward half of
/// the map; [`OoxmlAddresser::source_span`] is a thin wrapper.
fn source_span(part: &str, offsets: &OffsetMap, local: Range<usize>) -> Vec<SourceRef> {
    offsets
        .raw_ranges(local)
        .into_iter()
        .map(|range| SourceRef::in_part(range, part))
        .collect()
}

/// Reverse of [`source_span`]: locate the block indices and decoded-local
/// ranges that raw `source` references address. `blocks` yields each block's
/// address in item order. Each reference must lie within one block of its part,
/// and resolves to one edit of it.
///
/// Fails closed (no edits) when a reference names no part or lies in no block:
/// raw offsets are part-local, so a reference is never matched against another
/// part's blocks (two parts can share the same numeric offsets).
fn locate_source<'a>(
    blocks: impl Iterator<Item = &'a OoxmlAddress> + Clone,
    source: &[SourceRef],
) -> Vec<ItemEdit> {
    let mut edits = Vec::with_capacity(source.len());
    for reference in source {
        let Some(part) = reference.part.as_deref() else {
            return Vec::new();
        };
        let raw = &reference.range;
        let block = blocks.clone().enumerate().find(|(_, block)| {
            block.part.as_str() == part
                && block.span.start <= raw.start
                && raw.end <= block.span.end
        });
        let Some((item, block)) = block else {
            return Vec::new();
        };
        let decoded = block.offsets.decoded_ranges(raw.clone());
        let (Some(first), Some(last)) = (decoded.first(), decoded.last()) else {
            return Vec::new();
        };
        edits.push(ItemEdit {
            item,
            local: first.start..last.end,
        });
    }
    edits
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two parts whose blocks share the same numeric raw offsets. A selection
    /// must never aggregate references across them.
    fn two_parts() -> Vec<OoxmlAddress> {
        ["word/document.xml", "word/header1.xml"]
            .into_iter()
            .map(|part| OoxmlAddress {
                part: part.into(),
                span: 0..10,
                offsets: OffsetMap::identity(0, 10),
                holds: None,
            })
            .collect()
    }

    #[test]
    fn single_part_selection_resolves() {
        let parts = two_parts();
        let source = [SourceRef::in_part(2..5, "word/header1.xml")];
        let edits = locate_source(parts.iter(), &source);
        assert_eq!(
            edits,
            vec![ItemEdit {
                item: 1,
                local: 2..5
            }],
            "the header block"
        );
    }

    #[test]
    fn each_reference_resolves_in_its_own_part() {
        let parts = two_parts();
        // Two references with the same numeric offsets in different parts.
        let source = [
            SourceRef::in_part(2..5, "word/document.xml"),
            SourceRef::in_part(2..5, "word/header1.xml"),
        ];
        assert_eq!(
            locate_source(parts.iter(), &source),
            vec![
                ItemEdit {
                    item: 0,
                    local: 2..5
                },
                ItemEdit {
                    item: 1,
                    local: 2..5
                },
            ],
        );
    }

    #[test]
    fn a_reference_outside_every_block_fails_closed() {
        let parts = two_parts();
        let source = [
            SourceRef::in_part(2..5, "word/document.xml"),
            SourceRef::in_part(8..12, "word/header1.xml"),
        ];
        assert!(locate_source(parts.iter(), &source).is_empty());
    }
}
