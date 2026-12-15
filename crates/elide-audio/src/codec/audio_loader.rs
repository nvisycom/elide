//! [`AudioDocumentLoader`]: decode a clip into an audio document.

use elide_codec::content::ContentData;
use elide_codec::extract::{Field, FieldIds, FieldStream};
use elide_codec::{Decoded, DocumentLoader, FormatId, StrippedContent};
use elide_core::Result;
use elide_core::content::{ContentClass, EffectiveContentPolicy};
use elide_core::entity::{LabelRef, builtins};

use super::audio_document::{AudioDocument, TagPart, Tags};
use super::audio_stream::AudioStream;
use crate::AudioBuffer;
use crate::engine::tags::{self, TagField};
use crate::modality::AudioFormat;

/// The id of a clip's audio stream.
pub(super) const BODY_PART_ID: &str = "body";

/// The id of a clip's tags stream.
pub(super) const TAGS_PART_ID: &str = "tags";

/// A loader that decodes a clip into a document of an [`AudioStream`] and,
/// when the resolved policy keeps [`Properties`], a text stream of its tags.
///
/// Every tag is taken off the clip at decode. The text ones are surfaced when
/// properties are kept and written back on encode; the rest are stripped and
/// recorded as [`Properties`] whatever the policy, and a WAV's padding chunks
/// as [`PriorVersion`]. The engine's `tags` module lists which are which.
///
/// [`Properties`]: ContentClass::Properties
/// [`PriorVersion`]: ContentClass::PriorVersion
pub(crate) struct AudioDocumentLoader {
    format_id: FormatId,
    format: AudioFormat,
}

impl AudioDocumentLoader {
    /// A loader for `format_id` / `format`.
    pub(crate) fn new(format_id: FormatId, format: AudioFormat) -> Self {
        Self { format_id, format }
    }
}

impl DocumentLoader for AudioDocumentLoader {
    async fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> Result<Decoded> {
        // The registry routed to this loader for its one format; read the bytes
        // as exactly that, no re-detection.
        let bytes = content.into_bytes();
        let keeps = policy.keeps(ContentClass::Properties);
        let untagged = tags::untag(&bytes, self.format, keeps)?;
        let mut stripped = StrippedContent::new();
        stripped.record(ContentClass::PriorVersion, None, untagged.padding);
        stripped.record(ContentClass::Properties, None, untagged.unread);
        let body = untagged.body(bytes, self.format)?;
        let tags =
            (!untagged.fields.is_empty()).then(|| tag_stream(self.format_id, untagged.fields));
        let native = AudioDocument {
            clip: AudioStream::new(AudioBuffer::from_bytes(body, self.format)?, self.format_id)?,
            tags,
            format: self.format,
            written: Default::default(),
        };
        Ok(Decoded::new(native, Vec::new()).with_stripped(stripped))
    }
}

/// The tags of a clip's `fields`: a segment for each value and each non-empty
/// description, of class [`Properties`], labelled by what it holds.
///
/// A segment is named by its field's id, never by what the field reads, as
/// segment ids are reported: the id alone the first time (`TPE1`), numbered
/// after (`TPE1#2`). A field's second value and on are numbered beneath it
/// (`TPE1/2`), and its description is a segment of its own
/// (`TXXX/description`) labelled as words written about the recording.
///
/// [`Properties`]: ContentClass::Properties
fn tag_stream(format_id: FormatId, fields: Vec<TagField>) -> Tags {
    let mut ids = FieldIds::default();
    let mut items = Vec::with_capacity(fields.len());
    for (at, field) in fields.iter().enumerate() {
        let id = ids.next(&field.key.name());
        if let Some(description) = field.description.as_deref().filter(|d| !d.is_empty()) {
            items.push(Field {
                key: TagPart::Description(at),
                id: format!("{id}/description").into(),
                value: description.to_owned(),
                label: Some(LabelRef::from(&*builtins::COMMUNICATIONS_CONTENT)),
            });
        }
        for (n, value) in field.values.iter().enumerate() {
            items.push(Field {
                key: TagPart::Value(at, n),
                id: match n {
                    0 => id.clone(),
                    n => format!("{id}/{}", n + 1).into(),
                },
                value: value.clone(),
                label: field.key.label(),
            });
        }
    }
    Tags {
        fields,
        stream: FieldStream::new(format_id, ContentClass::Properties, items),
    }
}
