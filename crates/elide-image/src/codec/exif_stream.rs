//! [`ExifStream`]: an image's surfaced EXIF fields, the metadata part beside
//! the pixel stream.
//!
//! Streams each privacy-relevant EXIF field as a [`Metadata`] chunk labelled
//! with what it is, applies each redaction to the field's value (the whole
//! value, or the part a span narrows to), and writes the edited fields to the
//! image's shared buffer, a field left blank removed. The document then
//! encodes the buffer once, carrying both the pixel and the metadata edits.

use elide_codec::metadata::MetadataFields;
use elide_codec::{FlaggedItem, FormatId, Stream};
use elide_core::modality::metadata::{Metadata, MetadataData, MetadataLocation};
use elide_core::modality::{Chunk, DataReader, DataWriter};
use elide_core::redaction::Redactions;
use elide_core::{Component, Result};
use hipstr::HipStr;

use super::image_state::ImageState;

/// The EXIF metadata part: yields one chunk per surfaced field and edits the
/// fields in place on the shared [`ImageState`].
#[derive(Component)]
pub(super) struct ExifStream {
    state: ImageState,
    #[component(name)]
    format_id: FormatId,
    /// Every surfaced field, read once at decode and kept in document order.
    fields: MetadataFields,
    /// The keys of fields an edit removed with another field's group: gone
    /// from the image already, so a later redaction of one holds as it is.
    cleared: Vec<HipStr<'static>>,
}

impl ExifStream {
    /// The EXIF stream over `state`, reading its fields once.
    pub(super) fn new(state: ImageState, format_id: FormatId) -> Result<Self> {
        let fields = MetadataFields::new(state.metadata_fields()?);
        Ok(Self {
            state,
            format_id,
            fields,
            cleared: Vec::new(),
        })
    }
}

impl Stream<Metadata> for ExifStream {
    fn chunks(&self) -> Result<Vec<Chunk<Metadata>>> {
        Ok(self.fields.chunks())
    }

    fn flagged(&self) -> Result<Vec<FlaggedItem<Metadata>>> {
        Ok(self.fields.flagged())
    }
}

impl DataReader<Metadata> for ExifStream {
    async fn read_at(&self, location: &MetadataLocation) -> Result<MetadataData> {
        self.fields.read_at(location)
    }
}

impl DataWriter<Metadata> for ExifStream {
    async fn write_at(&mut self, redactions: Redactions<Metadata>) -> Result<()> {
        let redactions: Redactions<Metadata> = redactions
            .into_iter()
            .filter(|(location, _)| !self.cleared.contains(&location.key))
            .collect();
        // The fields change only once the image takes the edits too, and are
        // then read back from it: clearing a field's group removes fields no
        // redaction named.
        let mut fields = self.fields.clone();
        let edits = fields.redact(redactions)?;
        let edited: Vec<(&str, &str)> = edits
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        self.state.edit_metadata(&edited)?;
        let read = MetadataFields::new(self.state.metadata_fields()?);
        for chunk in self.fields.chunks() {
            let key = chunk.data.key;
            let named = edits
                .iter()
                .any(|(edited, _)| edited.as_str() == key.as_str());
            if !named && read.chunks().iter().all(|kept| kept.data.key != key) {
                self.cleared.push(key);
            }
        }
        self.fields = read;
        Ok(())
    }
}
