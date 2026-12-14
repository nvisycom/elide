//! [`FieldStream`]: a format's named fields as one text stream, a segment per
//! field.
//!
//! Document properties, EXIF tags, outline titles: each field is an item of
//! its own, named by its id and labelled by what it holds, so a detection or a
//! flag covers one field. Encode writes back only the fields a redaction
//! changed ([`edits`](FieldStream::edits)), each by its key. [`FieldIds`]
//! names fields that share a name apart.

use std::collections::{HashMap, HashSet};

use elide_core::content::ContentClass;
use elide_core::entity::LabelRef;
use elide_core::modality::text::{Text, TextData, TextLocation};
use elide_core::modality::{Chunk, DataReader, DataWriter};
use elide_core::redaction::Redactions;
use elide_core::{Component, Result};
use hipstr::HipStr;

use super::{ExtractStream, ExtractedItem, Unaddressed};
use crate::{FormatId, Stream};

/// One named field of a format, such as a document property.
///
/// The format keeps it at `key`; the stream names it by `id`.
#[derive(Debug, Clone)]
pub struct Field<K> {
    /// Where the format keeps the field, which encode writes it back by.
    pub key: K,
    /// The segment id the field is named by, unique in its stream.
    pub id: HipStr<'static>,
    /// The field's text.
    pub value: String,
    /// What the field holds, when its format knows.
    pub label: Option<LabelRef>,
}

/// A format's named fields as one text stream of a class.
///
/// Each field's text is kept as read, so encode writes back only what a
/// redaction changed.
#[derive(Component)]
pub struct FieldStream<K> {
    /// The fields, an item each.
    #[component(delegate)]
    stream: ExtractStream<K>,
    /// Each field's text as read, in item order.
    read: Vec<String>,
}

impl<K: Clone + Send + Sync + 'static> FieldStream<K> {
    /// The stream of `fields`, content of `class`, named after the format
    /// `format_id`.
    pub fn new(
        format_id: FormatId,
        class: ContentClass,
        fields: impl IntoIterator<Item = Field<K>>,
    ) -> Self {
        let (items, read) = fields
            .into_iter()
            .map(|field| {
                let item = ExtractedItem {
                    id: Some(field.id),
                    label: field.label,
                    ..ExtractedItem::new(field.key, field.value.clone())
                };
                (item, field.value)
            })
            .unzip();
        Self {
            stream: ExtractStream::new(format_id, items, Unaddressed).with_class(class),
            read,
        }
    }

    /// Each field a redaction changed, by its key, with its new text: empty
    /// for a field redacted away.
    pub fn edits(&self) -> Vec<(K, String)> {
        self.stream
            .items()
            .iter()
            .zip(&self.read)
            .filter(|(item, read)| item.value != **read)
            .map(|(item, _)| (item.address.clone(), item.value.clone()))
            .collect()
    }

    /// Whether the stream holds no field.
    pub fn is_empty(&self) -> bool {
        self.read.is_empty()
    }
}

impl<K: Clone + Send + Sync + 'static> Stream<Text> for FieldStream<K> {
    fn chunks(&self) -> Result<Vec<Chunk<Text>>> {
        self.stream.chunks()
    }

    fn class(&self) -> ContentClass {
        Stream::class(&self.stream)
    }

    fn lift(&self, chunk: &Chunk<Text>, local: TextLocation) -> Option<TextLocation> {
        self.stream.lift(chunk, local)
    }

    fn resolve(&self, location: TextLocation) -> Result<TextLocation> {
        self.stream.resolve(location)
    }
}

impl<K: Clone + Send + Sync + 'static> DataReader<Text> for FieldStream<K> {
    async fn read_at(&self, location: &TextLocation) -> Result<TextData> {
        self.stream.read_at(location).await
    }
}

impl<K: Clone + Send + Sync + 'static> DataWriter<Text> for FieldStream<K> {
    async fn write_at(&mut self, redactions: Redactions<Text>) -> Result<()> {
        self.stream.write_at(redactions).await
    }
}

/// Unique field ids: `name` the first time, then `name#2`, `name#3`, and on.
///
/// An id already given is skipped, so a name that itself reads like a
/// numbered one (`author#2`) never takes an id twice.
#[derive(Debug, Default)]
pub struct FieldIds {
    /// Every id given.
    taken: HashSet<HipStr<'static>>,
    /// The last number given to each name.
    numbers: HashMap<HipStr<'static>, usize>,
}

impl FieldIds {
    /// The next unique id for a field named `name`.
    pub fn next(&mut self, name: &str) -> HipStr<'static> {
        let name = HipStr::from(name);
        if self.taken.insert(name.clone()) {
            return name;
        }
        let number = self.numbers.entry(name.clone()).or_insert(1);
        loop {
            *number += 1;
            let id = HipStr::from(format!("{name}#{number}"));
            if self.taken.insert(id.clone()) {
                return id;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use elide_core::modality::text::TextReplacement;

    use super::*;

    fn field(key: &'static str, value: &str) -> Field<&'static str> {
        Field {
            key,
            id: key.into(),
            value: value.to_owned(),
            label: None,
        }
    }

    #[tokio::test]
    async fn only_fields_a_redaction_changed_are_edits() {
        let mut stream = FieldStream::new(
            FormatId::new("test"),
            ContentClass::Properties,
            [field("author", "Jane Roe"), field("title", "Plan")],
        );
        assert_eq!(Stream::class(&stream), ContentClass::Properties);
        assert!(stream.edits().is_empty());
        let author = stream.chunks().unwrap().remove(0);
        assert_eq!(author.id.as_deref(), Some("author"));
        stream
            .write_at(Redactions::from([(
                author.location,
                TextReplacement::Removed,
            )]))
            .await
            .unwrap();
        assert_eq!(stream.edits(), [("author", String::new())]);
    }

    #[test]
    fn field_ids_number_a_name_from_its_second_use() {
        let mut ids = FieldIds::default();
        let given: Vec<_> = ["author", "author", "title", "author"]
            .map(|name| ids.next(name))
            .into_iter()
            .collect();
        assert_eq!(given, ["author", "author#2", "title", "author#3"]);
    }

    #[test]
    fn field_ids_skip_an_id_already_given() {
        let mut ids = FieldIds::default();
        assert_eq!(ids.next("a#2"), "a#2");
        assert_eq!(ids.next("a"), "a");
        assert_eq!(ids.next("a"), "a#3");
        assert_eq!(ids.next("a#2"), "a#2#2");
    }
}
