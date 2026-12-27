//! [`AudioDocumentLoader`]: decode a clip into an audio document.

use elide_codec::content::ContentData;
use elide_codec::extract::typed::{OffsetRule, Precision, Precisions, StandardKind, TimestampForm};
use elide_codec::extract::{Field, FieldIds, FieldStream};
use elide_codec::{Decoded, DocumentLoader, FormatId, StrippedContent};
use elide_core::Result;
use elide_core::content::{ContentKind, EffectiveContentPolicy};
use elide_core::entity::{LabelRef, builtins};

use super::audio_document::{AudioDocument, TagPart, Tags};
use super::audio_stream::AudioStream;
use crate::AudioBuffer;
use crate::engine::tags::{self, Block, TagField};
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
/// [`Properties`]: ContentKind::Properties
/// [`PriorVersion`]: ContentKind::PriorVersion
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
        let keeps = policy.keeps(ContentKind::Properties);
        let untagged = tags::untag(&bytes, self.format, keeps)?;
        let mut stripped = StrippedContent::new();
        stripped.record(ContentKind::PriorVersion, None, untagged.padding);
        stripped.record(ContentKind::Properties, None, untagged.unread);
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

/// The timestamps an ID3v2.4 frame holds: a year down to the second, local,
/// with no offset.
const ID3_TIMESTAMP: TimestampForm = TimestampForm::new(
    Precisions::through(Precision::Year, Precision::Second),
    OffsetRule::Forbidden,
);

/// The dates a `LIST/INFO` creation date holds: a year down to the day.
const INFO_DATE: TimestampForm = TimestampForm::new(
    Precisions::through(Precision::Year, Precision::Day),
    OffsetRule::Forbidden,
);

/// The tags of a clip's `fields`: a segment for each value and each non-empty
/// description, of kind [`Properties`], labelled by what it holds.
///
/// A segment is named by its field's id, never by what the field reads, as
/// segment ids are reported: the id alone the first time (`TPE1`), numbered
/// after (`TPE1#2`). A field's second value and on are numbered beneath it
/// (`TPE1/2`), and its description is a segment of its own
/// (`TXXX/description`) labelled as words written about the recording.
///
/// [`Properties`]: ContentKind::Properties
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
                kind: StandardKind::Text,
            });
        }
        let kind = match (field.key.holds_date(), field.key.block) {
            (true, Block::Id3) => StandardKind::Timestamp(ID3_TIMESTAMP),
            (true, Block::Info) => StandardKind::Timestamp(INFO_DATE),
            (false, _) => StandardKind::Text,
        };
        for (n, value) in field.values.iter().enumerate() {
            items.push(Field {
                key: TagPart::Value(at, n),
                id: match n {
                    0 => id.clone(),
                    n => format!("{id}/{}", n + 1).into(),
                },
                value: value.clone(),
                label: field.key.label(),
                kind,
            });
        }
    }
    Tags {
        fields,
        stream: FieldStream::new(format_id, ContentKind::Properties, items),
    }
}
