//! What one walk over a document saw: the hidden content stripped, the charsets
//! its text was read in, the policy, the format, and the engine.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use elide_codec::content::{Charset, CharsetSource};
use elide_core::audit::AuditHash;
use elide_core::redaction::{HiddenContent, HiddenContentKind, HiddenContentPolicy};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::PartId;

/// The version of the engine that walked the document.
pub(crate) const ENGINE: &str = env!("CARGO_PKG_VERSION");

/// What one walk over the document saw, which the report keeps whole until the
/// next walk replaces it.
#[derive(Debug, Default, AuditHash)]
pub(crate) struct WalkRecord {
    /// The hidden content stripped.
    pub(crate) stripped: StrippedRecord,
    /// The charsets text parts were read in, when not UTF-8.
    pub(crate) charsets: CharsetRecord,
    /// The policy the document's hidden content was handled under.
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
    /// The hidden content stripped.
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
            policy: document.hidden_content_policy(),
            format: document.format_id().as_str().to_owned(),
            engine: ENGINE.to_owned(),
        }
    }
}

/// The hidden content a walk saw stripped, keyed by part and item, with how
/// many. Each walk builds its own and hands it to the report whole.
#[derive(Debug, Default, AuditHash)]
pub(crate) struct StrippedRecord(BTreeMap<(PartId, HiddenContent), usize>);

impl StrippedRecord {
    /// Record `count` of `content` stripped from `part`.
    pub(crate) fn record(&mut self, part: PartId, content: HiddenContent, count: usize) {
        if count > 0 {
            *self.0.entry((part, content)).or_default() += count;
        }
    }

    /// The record a stripped section lists, as it was written: one entry per
    /// part and item, each with a count of at least one, so none is added to
    /// another.
    ///
    /// # Errors
    ///
    /// A message naming an item listed with no count, or twice for one part.
    pub(crate) fn from_items(items: Vec<StrippedItem>) -> Result<Self, String> {
        let mut record = Self::default();
        for item in items {
            if item.count == 0 {
                return Err(format!(
                    "stripped item `{:?}` of part `{}` has no count",
                    item.content, item.part
                ));
            }
            if record.0.contains_key(&(item.part.clone(), item.content)) {
                return Err(format!(
                    "stripped item `{:?}` of part `{}` is listed twice",
                    item.content, item.part
                ));
            }
            record.record(item.part, item.content, item.count);
        }
        Ok(record)
    }

    /// Every record, ordered by part then item.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&PartId, &HiddenContent, usize)> {
        self.0
            .iter()
            .map(|((part, content), &count)| (part, content, count))
    }
}

/// One item of hidden content stripped from a document: where, what, how many.
///
/// As a [`Report`] records it. Never the stripped value itself, so the report
/// can be shared without shipping what was removed. It serializes as
/// `{ id, kind, item, count }`, its part's path as `id` and the item's [kind]
/// beside it, so a consumer can group entries without its own table.
///
/// [`Report`]: super::Report
/// [kind]: HiddenContent::kind
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrippedItem {
    /// The part it was stripped from: a document's own path, or a part within
    /// it (a removed or edited package part, an embedded file).
    pub part: PartId,
    /// The item stripped.
    pub content: HiddenContent,
    /// How many were stripped: elements, parts, blocks, or objects, as the
    /// format counts them.
    pub count: usize,
}

impl Serialize for StrippedItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            id: &'a PartId,
            #[serde(flatten)]
            item: Kinded,
            count: usize,
        }
        Wire {
            id: &self.part,
            item: Kinded(self.content),
            count: self.count,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StrippedItem {
    /// Deserialize from `{ id, kind, item, count }`, refusing a `kind` that is
    /// not the item's.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            id: PartId,
            #[serde(flatten)]
            item: Kinded,
            count: usize,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            part: wire.id,
            content: wire.item.0,
            count: wire.count,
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
        let mut record = Self::default();
        for item in items {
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
            match record.0.entry(item.part) {
                Entry::Occupied(entry) => {
                    return Err(format!(
                        "the charset of part `{}` is listed twice",
                        entry.key()
                    ));
                }
                Entry::Vacant(entry) => {
                    entry.insert((item.charset, item.source));
                }
            }
        }
        Ok(record)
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

/// A [`HiddenContent`] item written beside its [kind], as `{ kind, item }`, so
/// a consumer can group entries without its own table. Read back, a `kind` that
/// is not the item's is refused.
///
/// [kind]: HiddenContent::kind
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kinded(pub(crate) HiddenContent);

impl Serialize for Kinded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire {
            kind: HiddenContentKind,
            item: HiddenContent,
        }
        Wire {
            kind: self.0.kind(),
            item: self.0,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Kinded {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            kind: HiddenContentKind,
            item: HiddenContent,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.kind != wire.item.kind() {
            return Err(D::Error::custom(format!(
                "stripped item kind `{:?}` is not the kind of `{:?}`",
                wire.kind, wire.item
            )));
        }
        Ok(Self(wire.item))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::doc;
    use super::*;

    #[test]
    fn a_stripped_item_reads_back_only_with_its_own_kind() {
        let item = StrippedItem {
            part: doc(),
            content: HiddenContent::Comment,
            count: 2,
        };
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(
            serde_json::from_value::<StrippedItem>(json.clone()).unwrap(),
            item
        );

        let mut other = json;
        other["kind"] = serde_json::to_value(HiddenContent::Properties.kind()).unwrap();
        assert!(serde_json::from_value::<StrippedItem>(other).is_err());
    }
}
