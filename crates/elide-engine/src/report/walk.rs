//! What one walk over a document saw.
//!
//! It records the content stripped, the charsets its text was read in, the
//! policy, the format, and the engine.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use elide_codec::content::{Charset, CharsetSource};
use elide_core::audit::AuditHash;
use elide_core::content::{ContentCategory, ContentClass, HiddenContentPolicy, StrippedBy};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::PartId;

/// The version of the engine that walked the document.
pub(crate) const ENGINE: &str = env!("CARGO_PKG_VERSION");

/// What one walk over the document saw, which the report keeps whole until the
/// next walk replaces it.
#[derive(Debug, Default, AuditHash)]
pub(crate) struct WalkRecord {
    /// The content stripped.
    pub(crate) stripped: StrippedRecord,
    /// The charsets text parts were read in, when not UTF-8.
    pub(crate) charsets: CharsetRecord,
    /// The policy asked for the document's hidden content.
    pub(crate) policy: HiddenContentPolicy,
    /// The document's format, as its [`FormatId`] names it; empty until a walk.
    ///
    /// [`FormatId`]: elide_codec::FormatId
    pub(crate) format: String,
    /// The version of the engine that walked it; empty until a walk.
    pub(crate) engine: String,
}

/// What a walk saw of each document it decoded: the hidden content its decode
/// stripped, and the charset its text was read in. Each visitor keeps one,
/// which [`WalkRecord::new`] takes whole.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    /// The content stripped.
    pub(crate) stripped: StrippedRecord,
    /// The charsets text parts were read in, when not UTF-8.
    pub(crate) charsets: CharsetRecord,
}

impl WalkRecord {
    /// What a walk over `document` saw: what its decodes did (`seen`), and the
    /// document's policy and format, under this engine.
    pub(crate) fn new(document: &elide_codec::Document, seen: Seen) -> Self {
        Self {
            stripped: seen.stripped,
            charsets: seen.charsets,
            policy: document.hidden_content_policy().clone(),
            format: document.format_id().as_str().to_owned(),
            engine: ENGINE.to_owned(),
        }
    }
}

/// The content a walk saw stripped, keyed by part, class, and who stripped
/// it, with how many items. Each walk builds its own and hands it to the
/// report whole.
#[derive(Debug, Default, AuditHash)]
pub(crate) struct StrippedRecord(BTreeMap<(PartId, ContentClass, StrippedBy), usize>);

impl StrippedRecord {
    /// Record `count` items of `class` stripped from `part` by `stripped_by`.
    pub(crate) fn record(
        &mut self,
        part: PartId,
        class: ContentClass,
        count: usize,
        stripped_by: StrippedBy,
    ) {
        if count > 0 {
            *self.0.entry((part, class, stripped_by)).or_default() += count;
        }
    }

    /// The record a stripped section lists, as it was written: one entry per
    /// part, class, and who stripped it, each with a count of at least one,
    /// so none is added to another.
    ///
    /// # Errors
    ///
    /// A message naming a class listed with no count, or twice for one part
    /// and one stripper.
    pub(crate) fn from_items(items: Vec<StrippedItem>) -> Result<Self, String> {
        let entry = |item: StrippedItem| {
            if item.count == 0 {
                return Err(format!(
                    "stripped class `{}` of part `{}` has no count",
                    item.class, item.part
                ));
            }
            Ok(((item.part, item.class, item.stripped_by), item.count))
        };
        let twice = |(part, class, _): &(PartId, ContentClass, StrippedBy)| {
            format!("stripped class `{class}` of part `{part}` is listed twice")
        };
        collect_unique(items, entry, twice).map(Self)
    }

    /// Every record, ordered by part, class, then who stripped it.
    pub(crate) fn iter(&self) -> impl Iterator<Item = StrippedItem> + '_ {
        self.0
            .iter()
            .map(|((part, class, stripped_by), &count)| StrippedItem {
                part: part.clone(),
                class: *class,
                count,
                stripped_by: *stripped_by,
            })
    }
}

/// The map of `items` as `entry` keys each, refusing an item `entry` refuses
/// and a key listed twice, which `twice` names.
fn collect_unique<I, K: Ord, V>(
    items: Vec<I>,
    entry: impl Fn(I) -> Result<(K, V), String>,
    twice: impl Fn(&K) -> String,
) -> Result<BTreeMap<K, V>, String> {
    let mut map = BTreeMap::new();
    for item in items {
        let (key, value) = entry(item)?;
        match map.entry(key) {
            Entry::Occupied(entry) => return Err(twice(entry.key())),
            Entry::Vacant(entry) => {
                entry.insert(value);
            }
        }
    }
    Ok(map)
}

/// Content stripped from a document: where, what, how many items, and who
/// stripped it.
///
/// As a [`Report`] records it. Never the stripped value itself, so the report
/// can be shared without shipping what was removed. It serializes as
/// `{ id, category, class, count, stripped_by }`, its part's path as `id` and the
/// class's [category] beside it, so a consumer can group entries without its
/// own table.
///
/// [`Report`]: super::Report
/// [category]: ContentClass::category
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrippedItem {
    /// The part it was stripped from: a document's own path, or a part within
    /// it (a removed or edited package part, an embedded file).
    pub part: PartId,
    /// The class of what was stripped.
    pub class: ContentClass,
    /// How many items were stripped: elements, parts, blocks, or objects, as
    /// the format counts them.
    pub count: usize,
    /// Who stripped it: the policy, which asked for it, or the format, which
    /// could not keep what the policy asked.
    pub stripped_by: StrippedBy,
}

impl Serialize for StrippedItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            id: &'a PartId,
            #[serde(flatten)]
            class: Classed,
            count: usize,
            stripped_by: StrippedBy,
        }
        Wire {
            id: &self.part,
            class: Classed(self.class),
            count: self.count,
            stripped_by: self.stripped_by,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StrippedItem {
    /// Deserialize from `{ id, category, class, count, stripped_by }`, refusing a
    /// `category` that is not the class's.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            id: PartId,
            #[serde(flatten)]
            class: Classed,
            count: usize,
            stripped_by: StrippedBy,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            part: wire.id,
            class: wire.class.0,
            count: wire.count,
            stripped_by: wire.stripped_by,
        })
    }
}

/// The charsets a walk read text parts in, keyed by part: each part whose text
/// was not UTF-8, with how its charset was found. A guessed one is how a
/// reviewer learns the text was read on a guess.
#[derive(Debug, Default, AuditHash)]
pub(crate) struct CharsetRecord(BTreeMap<PartId, (String, CharsetSource)>);

impl CharsetRecord {
    /// Record that `part` was read in `charset`, unless that is UTF-8.
    pub(crate) fn record(&mut self, part: PartId, charset: &Charset) {
        if !charset.is_utf8() {
            self.0
                .insert(part, (charset.name().to_owned(), charset.source()));
        }
    }

    /// The record a charsets section lists, as it was written: one entry per
    /// part.
    ///
    /// # Errors
    ///
    /// A message naming a part listed twice, or one listed as read in UTF-8,
    /// which the record leaves out.
    pub(crate) fn from_items(items: Vec<CharsetItem>) -> Result<Self, String> {
        let entry = |item: CharsetItem| {
            if Charset::names_utf8(&item.charset) {
                return Err(format!(
                    "part `{}` is listed as read in UTF-8, which no charset record holds",
                    item.part
                ));
            }
            if !Charset::reads(&item.charset) {
                return Err(format!(
                    "part `{}` is listed as read in `{}`, which is no charset text is read in",
                    item.part, item.charset
                ));
            }
            Ok((item.part, (item.charset, item.source)))
        };
        let twice = |part: &PartId| format!("the charset of part `{part}` is listed twice");
        collect_unique(items, entry, twice).map(Self)
    }

    /// Every record, ordered by part.
    pub(crate) fn iter(&self) -> impl Iterator<Item = CharsetItem> + '_ {
        self.0.iter().map(|(part, (charset, source))| CharsetItem {
            part: part.clone(),
            charset: charset.clone(),
            source: *source,
        })
    }
}

/// The charset a text part was read in, when it was not UTF-8: where, which,
/// and how it was found.
///
/// As a [`Report`] records it. It serializes as `{ id, charset, source }`, its
/// part's path as `id`.
///
/// [`Report`]: super::Report
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The charset a text part was read in, when it was not UTF-8: the part's path \
        as `id`, the `charset`, and how it was found, as `source`."
    )
)]
pub struct CharsetItem {
    /// The part read in it.
    #[serde(rename = "id")]
    pub part: PartId,
    /// The charset's name (`windows-1252`, `Shift_JIS`).
    #[cfg_attr(
        feature = "schema",
        schemars(description = "The charset's name, such as `windows-1252` or `Shift_JIS`.")
    )]
    pub charset: String,
    /// How it was found: declared, or guessed from the bytes.
    pub source: CharsetSource,
}

/// A [`ContentClass`] written beside its [category], as
/// `{ category, class }`, so a consumer can group entries without its own
/// table. Read back, a `category` that is not the class's is refused.
///
/// [category]: ContentClass::category
#[derive(Debug, Clone, Copy)]
pub(crate) struct Classed(pub(crate) ContentClass);

impl Serialize for Classed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire {
            category: ContentCategory,
            class: ContentClass,
        }
        Wire {
            category: self.0.category(),
            class: self.0,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Classed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            category: ContentCategory,
            class: ContentClass,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.category != wire.class.category() {
            return Err(D::Error::custom(format!(
                "category `{}` is not the category of class `{}`",
                wire.category, wire.class
            )));
        }
        Ok(Self(wire.class))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::doc;
    use super::*;

    /// What the policy and the format strip of one class at one part are
    /// counted apart, each with who stripped it.
    #[test]
    fn a_class_stripped_by_policy_and_by_format_keeps_both() {
        let mut record = StrippedRecord::default();
        record.record(doc(), ContentClass::Comment, 2, StrippedBy::Policy);
        record.record(doc(), ContentClass::Comment, 1, StrippedBy::Format);
        record.record(doc(), ContentClass::Comment, 1, StrippedBy::Policy);
        let counts: Vec<(StrippedBy, usize)> = record
            .iter()
            .map(|item| (item.stripped_by, item.count))
            .collect();
        assert_eq!(counts, [(StrippedBy::Policy, 3), (StrippedBy::Format, 1)]);
    }

    #[test]
    fn a_stripped_item_reads_back_only_with_its_own_category() {
        let item = StrippedItem {
            part: doc(),
            class: ContentClass::Comment,
            count: 2,
            stripped_by: StrippedBy::Format,
        };
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(
            serde_json::from_value::<StrippedItem>(json.clone()).unwrap(),
            item
        );

        let mut other = json;
        other["category"] = serde_json::to_value(ContentClass::Properties.category()).unwrap();
        assert!(serde_json::from_value::<StrippedItem>(other).is_err());
    }
}
