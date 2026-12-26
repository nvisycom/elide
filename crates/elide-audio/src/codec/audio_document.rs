//! [`AudioDocument`]: a decoded clip and its surfaced tags.

use std::sync::{Mutex, PoisonError};

use elide_codec::content::ContentData;
use elide_codec::extract::FieldStream;
use elide_codec::{EncodeContext, LocalId, Native, StreamMut};
use elide_core::modality::text::Text;
use elide_core::{Error, Result};

use super::audio_loader::{BODY_PART_ID, TAGS_PART_ID};
use super::audio_stream::AudioStream;
use crate::engine::tags::{self, TagField};
use crate::modality::{Audio, AudioFormat};

/// A decoded clip: its audio stream and, when properties are kept and it has
/// any, its tags. The encoded clip carries the tags as their stream reads, and
/// nothing else beside its samples.
pub(super) struct AudioDocument {
    /// The clip.
    pub(super) clip: AudioStream,
    /// The clip's tags.
    pub(super) tags: Option<Tags>,
    /// The clip's container format, to write and read the encoded output's
    /// tags.
    pub(super) format: AudioFormat,
    /// The fields the last encode wrote, as they read back: all the output may
    /// carry.
    pub(super) written: Mutex<Vec<TagField>>,
}

/// A clip's tags: the fields as read, and the stream of their text.
pub(super) struct Tags {
    /// The fields as read, in the order they are written back.
    pub(super) fields: Vec<TagField>,
    /// Their text, a segment for each value and each description, which
    /// redaction edits.
    pub(super) stream: FieldStream<TagPart>,
}

/// What text of a field a tag segment holds, by the field's index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TagPart {
    /// The field's value of the second index.
    Value(usize, usize),
    /// The field's description.
    Description(usize),
}

impl AudioDocument {
    /// The fields as their segments read now.
    fn edited(&self) -> Vec<TagField> {
        let Some(tags) = &self.tags else {
            return Vec::new();
        };
        let mut fields = tags.fields.clone();
        for (part, value) in tags.stream.edits() {
            // A value given none is emptied, which a field drops as it is
            // written.
            let text = value.map_or_else(String::new, |value| value.to_string());
            match part {
                TagPart::Value(at, n) => fields[at].values[n] = text,
                TagPart::Description(at) => fields[at].description = Some(text),
            }
        }
        fields
    }
}

impl Native for AudioDocument {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        let mut streams = vec![(
            LocalId::new(BODY_PART_ID),
            StreamMut::new::<Audio, _>(&mut self.clip),
        )];
        if let Some(tags) = &mut self.tags {
            streams.push((
                LocalId::new(TAGS_PART_ID),
                StreamMut::new::<Text, _>(&mut tags.stream),
            ));
        }
        streams
    }

    /// The clip with its redactions applied, carrying each tag a redaction
    /// left text: a tag whose values and description are redacted to nothing
    /// is removed.
    fn encode(&self, _context: EncodeContext<'_>) -> Result<ContentData> {
        let clip = self.clip.clip.encode()?;
        let (out, written) = tags::retag(clip, self.format, self.edited())?;
        *self.written.lock().unwrap_or_else(PoisonError::into_inner) = written;
        Ok(ContentData::new(out))
    }

    /// The output must carry exactly the tags the encode wrote, in the order
    /// it wrote them, and no other: none at all when properties are stripped.
    fn validate(&self, output: &ContentData) -> Result<()> {
        let read = tags::untag(output.as_bytes(), self.format, true)?;
        let written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        if read.unread + read.padding > 0 || read.fields != *written {
            return Err(Error::sanitization(
                "encoded audio carries tags other than the ones written back",
            ));
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "wav"))]
mod tests {
    use elide_codec::content::ContentData;
    use elide_codec::extract::typed::FieldKind;
    use elide_codec::extract::{Field, FieldStream};
    use elide_codec::{FormatId, Native};
    use elide_core::ErrorKind;
    use elide_core::content::ContentKind;

    use super::{AudioDocument, TagPart, Tags};
    use crate::codec::audio_stream::AudioStream;
    use crate::codec::test_support::with_chunk;
    use crate::engine::tags::{Block, TagField, TagKey};
    use crate::modality::AudioFormat;
    use crate::{AudioBuffer, test_util};

    /// A document of the test clip, with no tags surfaced.
    fn document() -> AudioDocument {
        let clip = AudioBuffer::open(&test_util::wav_ramp(1), AudioFormat::Wav).unwrap();
        AudioDocument {
            clip: AudioStream::new(clip, FormatId::new("elide.audio.wav")).unwrap(),
            tags: None,
            format: AudioFormat::Wav,
            written: Default::default(),
        }
    }

    #[test]
    fn a_tagged_output_is_refused_as_a_sanitization_failure() {
        let tagged = with_chunk(
            &test_util::wav_ramp(1),
            b"LIST\x12\x00\x00\x00INFOIART\x06\x00\x00\x00Jane R",
        );
        let error = document()
            .validate(&ContentData::from(tagged))
            .expect_err("tagged output");
        assert_eq!(error.kind(), ErrorKind::Sanitization);
    }

    #[test]
    fn padding_in_the_output_is_refused() {
        let padded = with_chunk(&test_util::wav_ramp(1), b"JUNK\x04\x00\x00\x00Jane");
        let error = document()
            .validate(&ContentData::from(padded))
            .expect_err("padded output");
        assert_eq!(error.kind(), ErrorKind::Sanitization);
        assert!(
            document()
                .validate(&ContentData::new(test_util::wav_ramp(1)))
                .is_ok()
        );
    }

    /// A document of the test clip, with the one tag `IART` reading `value`
    /// surfaced and written.
    fn tagged_document(value: &str) -> AudioDocument {
        let format_id = FormatId::new("elide.audio.wav");
        let field = TagField {
            key: TagKey::new(Block::Info, *b"IART"),
            description: None,
            values: vec![value.to_owned()],
            latin1: false,
        };
        let item = Field {
            key: TagPart::Value(0, 0),
            id: "IART".into(),
            value: value.to_owned(),
            label: None,
            kind: FieldKind::Text,
        };
        AudioDocument {
            tags: Some(Tags {
                fields: vec![field.clone()],
                stream: FieldStream::new(format_id, ContentKind::Properties, [item]),
            }),
            written: vec![field].into(),
            ..document()
        }
    }

    /// When properties are kept, the output must carry the tags written and no
    /// others.
    #[test]
    fn an_output_whose_tags_differ_from_the_ones_written_is_refused() {
        let artist = |value: &[u8; 6]| {
            let mut chunk = b"LIST\x12\x00\x00\x00INFOIART\x06\x00\x00\x00".to_vec();
            chunk.extend(value);
            with_chunk(&test_util::wav_ramp(1), &chunk)
        };
        let document = tagged_document("Jane R");
        assert!(
            document
                .validate(&ContentData::from(artist(b"Jane R")))
                .is_ok()
        );
        for output in [
            artist(b"John R"),
            test_util::wav_ramp(1).to_vec(),
            with_chunk(
                &artist(b"Jane R"),
                b"LIST\x12\x00\x00\x00INFOICMT\x06\x00\x00\x00Jane R",
            ),
        ] {
            let error = document
                .validate(&ContentData::from(output))
                .expect_err("tags other than the ones written");
            assert_eq!(error.kind(), ErrorKind::Sanitization);
        }
    }
}
