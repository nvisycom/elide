//! [`StrippedContent`]: the record of what a decode stripped from a document.

use std::collections::BTreeMap;

use elide_core::content::ContentClass;

use super::LocalId;

/// One entry of a [`StrippedContent`] record: what was stripped, and where.
///
/// It names the class of what was stripped, the part it was stripped from or
/// with, and how many items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stripped {
    /// The class of what was stripped.
    pub class: ContentClass,
    /// The container-local part it was stripped from or with (a removed or
    /// edited package part), or `None` for the document as a whole.
    pub at: Option<LocalId>,
    /// How many were stripped: elements, parts, blocks, or objects, as the
    /// format counts them.
    pub count: usize,
}

/// What a decode stripped from a document, one entry per class and place.
///
/// A format records each item as it strips it; the record never holds the
/// stripped value itself, only what it was, where, and how many, so it can be
/// reported without shipping what was removed. A document whose record is empty
/// was not changed by decode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StrippedContent(BTreeMap<(ContentClass, Option<LocalId>), usize>);

impl StrippedContent {
    /// An empty record.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `count` items of `class` stripped from or with the part `at`
    /// (`None` for the document as a whole). A zero `count` records nothing.
    pub fn record(&mut self, class: ContentClass, at: Option<LocalId>, count: usize) {
        if count > 0 {
            *self.0.entry((class, at)).or_default() += count;
        }
    }

    /// Add every entry of `other` to this record.
    pub fn merge(&mut self, other: Self) {
        for ((class, at), count) in other.0 {
            self.record(class, at, count);
        }
    }

    /// Whether nothing was stripped.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every entry, ordered by class then place.
    pub fn iter(&self) -> impl Iterator<Item = Stripped> + '_ {
        self.0.iter().map(|((class, at), &count)| Stripped {
            class: *class,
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
        record.record(ContentClass::Comment, Some(LocalId::new("a.xml")), 2);
        record.record(ContentClass::Comment, Some(LocalId::new("a.xml")), 3);
        record.record(ContentClass::Comment, None, 1);
        record.record(ContentClass::Thumbnail, None, 0);
        let entries: Vec<Stripped> = record.iter().collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].at, None);
        assert_eq!(entries[1].count, 5);
    }
}
