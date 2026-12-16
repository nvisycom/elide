//! [`StrippedContent`]: the record of what a decode stripped from a document.

use std::collections::BTreeMap;

use elide_core::content::ContentKind;

use super::LocalId;

/// One entry of a [`StrippedContent`] record: what was stripped, and where.
///
/// It names the kind of what was stripped, the part it was stripped from or
/// with, and how many items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stripped {
    /// The kind of what was stripped.
    pub kind: ContentKind,
    /// The container-local part it was stripped from or with (a removed or
    /// edited package part), or `None` for the document as a whole.
    pub at: Option<LocalId>,
    /// How many were stripped: elements, parts, blocks, or objects, as the
    /// format counts them.
    pub count: usize,
}

/// What a decode stripped from a document, one entry per kind and place.
///
/// A format records each item as it strips it; the record never holds the
/// stripped value itself, only what it was, where, and how many, so it can be
/// reported without shipping what was removed. A document whose record is empty
/// was not changed by decode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StrippedContent(BTreeMap<(ContentKind, Option<LocalId>), usize>);

impl StrippedContent {
    /// An empty record.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `count` items of `kind` stripped from or with the part `at`
    /// (`None` for the document as a whole). A zero `count` records nothing.
    pub fn record(&mut self, kind: ContentKind, at: Option<LocalId>, count: usize) {
        if count > 0 {
            *self.0.entry((kind, at)).or_default() += count;
        }
    }

    /// Add every entry of `other` to this record.
    pub fn merge(&mut self, other: Self) {
        for ((kind, at), count) in other.0 {
            self.record(kind, at, count);
        }
    }

    /// Whether nothing was stripped.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every entry, ordered by kind then place.
    pub fn iter(&self) -> impl Iterator<Item = Stripped> + '_ {
        self.0.iter().map(|((kind, at), &count)| Stripped {
            kind: *kind,
            at: at.clone(),
            count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_for_the_same_item_and_place_add_up() {
        let mut record = StrippedContent::new();
        record.record(ContentKind::Comment, Some(LocalId::new("a.xml")), 2);
        record.record(ContentKind::Comment, Some(LocalId::new("a.xml")), 3);
        record.record(ContentKind::Comment, None, 1);
        record.record(ContentKind::Thumbnail, None, 0);
        let entries: Vec<Stripped> = record.iter().collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].at, None);
        assert_eq!(entries[1].count, 5);
    }
}
