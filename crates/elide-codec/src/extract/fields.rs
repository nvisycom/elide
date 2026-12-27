//! [`FieldStream`]: a format's named fields as one text stream, a segment per
//! field.
//!
//! Document properties, EXIF tags, outline titles: each field is an item of
//! its own, named by its id and labelled by what it holds, so a detection or a
//! flag covers one field. Each field says what it holds ([`FieldKind`]), which
//! surfaces its stored text, so encode writes back only the fields a redaction
//! changed, each by its key with the value its kind reads, or none when it is
//! removed ([`edits`]). [`FieldIds`] names fields that share a name apart.
//!
//! [`edits`]: FieldStream::edits

use std::collections::{HashMap, HashSet};

use elide_core::content::ContentKind;
use elide_core::entity::LabelRef;
use elide_core::modality::text::{Text, TextData, TextLocation};
use elide_core::modality::{Chunk, DataReader, DataWriter};
use elide_core::redaction::Redactions;
use elide_core::{Component, Result};
use hipstr::HipStr;

use super::typed::{FieldKind, StandardKind};
use super::{ExtractStream, ExtractedItem, Unaddressed};
use crate::{FormatId, Stream};

/// One named field of a format, such as a document property.
///
/// The format keeps it at `key`; the stream names it by `id`.
#[derive(Debug, Clone)]
pub struct Field<K, T = StandardKind> {
    /// Where the format keeps the field, which encode writes it back by.
    pub key: K,
    /// The segment id the field is named by, unique in its stream.
    pub id: HipStr<'static>,
    /// The field's text as its format stores it, which its kind surfaces.
    pub value: String,
    /// What the field holds, when its format knows.
    pub label: Option<LabelRef>,
    /// What kind of value the field holds, which decides the text it is
    /// surfaced as and the values it takes.
    pub kind: T,
}

/// A format's named fields as one text stream of a kind.
///
/// Each field's text is kept as read, so encode writes back only what a
/// redaction changed.
#[derive(Component)]
pub struct FieldStream<K, T = StandardKind> {
    /// The fields, an item each.
    #[component(delegate)]
    stream: ExtractStream<K>,
    /// Each field as surfaced, in item order.
    read: Vec<ReadField<T>>,
}

/// A field as it was surfaced: its text, and the kind of value it holds.
struct ReadField<T> {
    text: String,
    kind: T,
}

impl<K, T> FieldStream<K, T>
where
    K: Clone + Send + Sync + 'static,
    T: FieldKind + Send + Sync + 'static,
{
    /// The stream of `fields`, each surfaced by its kind, content of `kind`,
    /// named after the format `format_id`.
    pub fn new(
        format_id: FormatId,
        kind: ContentKind,
        fields: impl IntoIterator<Item = Field<K, T>>,
    ) -> Self {
        let (items, read) = fields
            .into_iter()
            .map(|field| {
                let text = field.kind.surfaced(field.value);
                let item = ExtractedItem {
                    id: Some(field.id),
                    label: field.label,
                    ..ExtractedItem::new(field.key, text.clone())
                };
                let read = ReadField {
                    text,
                    kind: field.kind,
                };
                (item, read)
            })
            .unzip();
        Self {
            stream: ExtractStream::new(format_id, items, Unaddressed).with_kind(kind),
            read,
        }
    }

    /// Each field a redaction changed, by its key, with the value its kind
    /// reads ([`FieldKind::read`]), or `None` for a field to remove: one
    /// redacted away, or given a value its kind cannot hold.
    pub fn edits(&self) -> Vec<(K, Option<T::Value>)> {
        self.stream
            .items()
            .iter()
            .zip(&self.read)
            .filter(|(item, read)| item.value != read.text)
            .map(|(item, read)| {
                let value = (!item.value.is_empty())
                    .then(|| read.kind.read(&item.value))
                    .flatten();
                (item.address.clone(), value)
            })
            .collect()
    }

    /// Whether the stream holds no field.
    pub fn is_empty(&self) -> bool {
        self.read.is_empty()
    }
}

impl<K, T> Stream<Text> for FieldStream<K, T>
where
    K: Clone + Send + Sync + 'static,
    T: FieldKind + Send + Sync + 'static,
{
    fn chunks(&self) -> Result<Vec<Chunk<Text>>> {
        self.stream.chunks()
    }

    fn kind(&self) -> ContentKind {
        Stream::kind(&self.stream)
    }

    fn lift(&self, chunk: &Chunk<Text>, local: TextLocation) -> Option<TextLocation> {
        self.stream.lift(chunk, local)
    }

    fn resolve(&self, location: TextLocation) -> Result<TextLocation> {
        self.stream.resolve(location)
    }
}

impl<K, T> DataReader<Text> for FieldStream<K, T>
where
    K: Clone + Send + Sync + 'static,
    T: FieldKind + Send + Sync + 'static,
{
    async fn read_at(&self, location: &TextLocation) -> Result<TextData> {
        self.stream.read_at(location).await
    }
}

impl<K, T> DataWriter<Text> for FieldStream<K, T>
where
    K: Clone + Send + Sync + 'static,
    T: FieldKind + Send + Sync + 'static,
{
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
    use crate::extract::typed::{OffsetRule, Precision, Precisions, TimestampForm};

    fn field(key: &'static str, value: &str) -> Field<&'static str> {
        Field {
            key,
            id: key.into(),
            value: value.to_owned(),
            label: None,
            kind: StandardKind::Text,
        }
    }

    /// `stream`'s first field rewritten to `text`.
    async fn rewrite_first(stream: &mut FieldStream<&'static str>, text: &str) {
        let first = stream.chunks().unwrap().remove(0);
        stream
            .write_at(Redactions::from([(
                first.location,
                TextReplacement::Replaced(text.to_owned()),
            )]))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn only_fields_a_redaction_changed_are_edits() {
        let mut stream = FieldStream::new(
            FormatId::new("test"),
            ContentKind::Properties,
            [field("author", "Jane Roe"), field("title", "Plan")],
        );
        assert_eq!(Stream::kind(&stream), ContentKind::Properties);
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
        assert_eq!(stream.edits(), [("author", None)]);
    }

    /// A field takes a new value only of its kind, and is removed given
    /// anything else.
    #[tokio::test]
    async fn a_field_takes_only_a_value_of_its_kind() {
        let created = || Field {
            kind: StandardKind::Timestamp(TimestampForm::new(
                Precisions::through(Precision::Year, Precision::Day),
                OffsetRule::Forbidden,
            )),
            ..field("created", "2024-01-02")
        };
        let mut stream =
            FieldStream::new(FormatId::new("test"), ContentKind::Properties, [created()]);
        rewrite_first(&mut stream, "2024").await;
        assert_eq!(stream.edits(), [("created", Some("2024".to_owned()))]);

        let mut stream =
            FieldStream::new(FormatId::new("test"), ContentKind::Properties, [created()]);
        rewrite_first(&mut stream, "[DATE]").await;
        assert_eq!(stream.edits(), [("created", None)]);
    }

    /// A kind whose format stores text in lower case and surfaces it in
    /// upper case.
    struct Shouted;

    impl FieldKind for Shouted {
        type Value = String;

        fn surfaced(&self, stored: String) -> String {
            stored.to_uppercase()
        }

        fn read(&self, text: &str) -> Option<String> {
            Some(text.to_lowercase())
        }
    }

    /// A field is surfaced by its kind, and a redacted one written back as
    /// its kind reads it.
    #[tokio::test]
    async fn a_field_is_surfaced_and_read_by_its_kind() {
        let author = Field {
            key: "author",
            id: "author".into(),
            value: "jane roe".to_owned(),
            label: None,
            kind: Shouted,
        };
        let mut stream = FieldStream::new(FormatId::new("test"), ContentKind::Properties, [author]);
        let chunk = stream.chunks().unwrap().remove(0);
        assert_eq!(chunk.data.as_str(), "JANE ROE");
        assert!(stream.edits().is_empty());
        stream
            .write_at(Redactions::from([(
                chunk.location,
                TextReplacement::Replaced("[NAME]".to_owned()),
            )]))
            .await
            .unwrap();
        assert_eq!(stream.edits(), [("author", Some("[name]".to_owned()))]);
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
