//! The `#exif` part: an image's surfaced EXIF fields as its properties, a text
//! segment per field.
//!
//! Each field is a segment of its own, named by its key (`GPSLatitude`) and
//! labelled with what it is, so a detection or a flag covers one field. On
//! encode a field is written back only when a redaction changed it, and one
//! left blank is removed.
//!
//! A field is removed with its whole group (the GPS IFD for a coordinate, the
//! device tags for a camera's make), so a redaction of one field removes the
//! fields of its group too: the stream reflects that, leaving each of them
//! blank, read as removed, as the encoded image will have them.

use elide_codec::extract::FieldStream;
use elide_codec::{FormatId, Stream};
use elide_core::content::ContentClass;
use elide_core::modality::text::{Text, TextData, TextLocation, TextReplacement};
use elide_core::modality::{Chunk, DataReader, DataWriter};
use elide_core::redaction::Redactions;
use elide_core::{Component, Result};
use exifkit::Exif;

use crate::exif::{Field, groups, stream_fields};

/// The image's properties stream: a field per surfaced EXIF tag, whose
/// redactions remove the fields they clear the group of with them.
#[derive(Component)]
pub(super) struct PropertiesStream {
    /// The fields, an item each.
    #[component(delegate)]
    fields: FieldStream<Field>,
    /// For each field, the others a redaction of it removes with its group.
    groups: Vec<(Field, Vec<Field>)>,
}

impl PropertiesStream {
    /// The properties stream of the EXIF `exif`: an item per surfaced field,
    /// none without EXIF.
    pub(super) fn new(exif: Option<&Exif>, format_id: FormatId) -> Self {
        let (fields, groups) =
            exif.map_or_else(Default::default, |exif| (stream_fields(exif), groups(exif)));
        Self {
            fields: FieldStream::new(format_id, ContentClass::Properties, fields),
            groups,
        }
    }

    /// Each field a redaction changed, with its new value: blank for a field
    /// to remove.
    pub(super) fn edits(&self) -> Vec<(Field, String)> {
        self.fields.edits()
    }
}

impl Stream<Text> for PropertiesStream {
    fn chunks(&self) -> Result<Vec<Chunk<Text>>> {
        self.fields.chunks()
    }

    fn class(&self) -> ContentClass {
        Stream::class(&self.fields)
    }

    fn lift(&self, chunk: &Chunk<Text>, local: TextLocation) -> Option<TextLocation> {
        self.fields.lift(chunk, local)
    }

    fn resolve(&self, location: TextLocation) -> Result<TextLocation> {
        self.fields.resolve(location)
    }
}

impl DataReader<Text> for PropertiesStream {
    async fn read_at(&self, location: &TextLocation) -> Result<TextData> {
        self.fields.read_at(location).await
    }
}

impl DataWriter<Text> for PropertiesStream {
    /// Write `redactions`, then remove each field, not itself edited, whose
    /// group an edited field clears.
    async fn write_at(&mut self, redactions: Redactions<Text>) -> Result<()> {
        self.fields.write_at(redactions).await?;
        let edited: Vec<Field> = self.edits().into_iter().map(|(field, _)| field).collect();
        let cleared: Vec<&str> = self
            .groups
            .iter()
            .filter(|(field, _)| edited.contains(field))
            .flat_map(|(_, siblings)| siblings)
            .filter(|sibling| !edited.contains(sibling))
            .map(|sibling| sibling.key())
            .collect();
        if cleared.is_empty() {
            return Ok(());
        }
        let removed: Redactions<Text> = self
            .fields
            .chunks()?
            .into_iter()
            .filter(|chunk| chunk.id.as_deref().is_some_and(|id| cleared.contains(&id)))
            .map(|chunk| (chunk.location, TextReplacement::Removed))
            .collect();
        self.fields.write_at(removed).await
    }
}
