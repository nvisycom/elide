//! Container tags: the tags an audio file carries beside its samples.
//!
//! An MP3 carries ID3v2 tags at its start (and rarely, with a footer, at its
//! end), an ID3v1 tag, an APEv2 tag, and a Lyrics3 block at its end: titles,
//! artists, comments, cover art, encoder settings. A WAV carries `LIST/INFO`,
//! `id3 `, broadcast (`bext`), iXML, and XMP chunks beside its format and
//! sample data.
//!
//! [`untag`] finds every one of them, and reads the ones that are a key and
//! text values into [`TagField`]s: the text frames, comments, and lyrics of an
//! ID3v2 tag (`id3`), whether an MP3's or a WAV's `id3 ` chunk, and the chunks
//! of a WAV's `LIST/INFO` (`wav`). The rest (a picture or another binary frame,
//! an ID3v1, APEv2, or Lyrics3 block, a broadcast or XMP chunk, the encoder
//! version a LAME tag records) cannot be written back field by field, so it is
//! only counted. [`Untagged::body`] is the clip without them, and [`retag`]
//! writes fields back onto it: an MP3's as an ID3v2.4 tag before its frames,
//! a WAV's as a `LIST/INFO` chunk and an `id3 ` chunk after its samples.
//!
//! Fields are read in the form they are written in ([`TagField::canonical`]),
//! so a clip written back unredacted reads back as the same fields.

mod id3;
#[cfg(feature = "mp3")]
mod mp3;
#[cfg(feature = "wav")]
mod wav;

use std::borrow::Cow;
use std::ops::Range;

use bytes::Bytes;
use elide_core::entity::LabelRef;
use elide_core::{Error, Result};

#[cfg(test)]
pub(crate) use self::id3::build as id3_build;
use crate::modality::AudioFormat;

/// What [`untag`] finds in a clip: the fields its tags hold, how many other
/// tag items and padding blocks it carries, and where the clip's own bytes
/// lie.
#[derive(Debug, Default)]
pub(crate) struct Untagged {
    /// The text fields of its tags, in the order they are written back.
    pub(crate) fields: Vec<TagField>,
    /// The tag items no field holds, one for each frame, chunk, or block (a
    /// whole ID3v1, APEv2, or Lyrics3 block, a tag that does not parse, the
    /// encoder version of a LAME tag). Every text frame and chunk counts here
    /// when fields are not read.
    pub(crate) unread: usize,
    /// Padding: the chunks a WAV writer reserves space with, and an ID3v2
    /// tag's padding when it holds stale bytes. Either can keep what an earlier
    /// save wrote.
    pub(crate) padding: usize,
    /// Whether text fields are read, rather than counted.
    read_fields: bool,
    /// The byte ranges that are no tag: an MP3's frame stream, a WAV's
    /// playback chunks.
    kept: Vec<Range<usize>>,
}

impl Untagged {
    /// A scan that reads text fields when `read_fields`, else counts them.
    fn new(read_fields: bool) -> Self {
        Self {
            read_fields,
            ..Self::default()
        }
    }

    /// The `format` clip `bytes` this was read from, with every tag removed.
    pub(crate) fn body(&self, bytes: Bytes, format: AudioFormat) -> Result<Bytes> {
        match format {
            #[cfg(feature = "wav")]
            AudioFormat::Wav => wav::body(bytes, &self.kept),
            #[cfg(feature = "mp3")]
            AudioFormat::Mp3 => Ok(mp3::body(bytes, self.kept[0].clone())),
            #[allow(unreachable_patterns)]
            _ => Err(unavailable(format)),
        }
    }
}

/// One text field of a tag: its key, its description, and its values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TagField {
    /// Where the field is written back.
    pub(crate) key: TagKey,
    /// The description of an ID3v2 comment, lyrics, or user-defined text
    /// frame, which tells it from another of the same id; `None` for a field
    /// that has none. It is content, as the values are.
    pub(crate) description: Option<String>,
    /// What it reads: one value, or more in a frame that holds a list.
    pub(crate) values: Vec<String>,
    /// Whether a `LIST/INFO` value was read in ISO-8859-1 rather than UTF-8.
    pub(crate) latin1: bool,
}

impl TagField {
    /// The field as it is written and reads back, or `None` when it reads
    /// back as nothing.
    ///
    /// A NUL separates values, so each value is split at its NULs and an
    /// empty one dropped; a description loses its NULs. A field left with
    /// neither a value nor a description reads back as nothing.
    pub(crate) fn canonical(mut self) -> Option<Self> {
        if self.values.iter().any(|v| v.is_empty() || v.contains('\0')) {
            self.values = (self.values.iter())
                .flat_map(|value| value.split('\0'))
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(description) = &mut self.description {
            description.retain(|c| c != '\0');
        }
        let empty =
            self.values.is_empty() && self.description.as_ref().is_none_or(String::is_empty);
        (!empty).then_some(self)
    }
}

/// The tag block a field is read from and written back into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Block {
    /// An ID3v2 tag: an MP3's, or a WAV's `id3 ` chunk.
    Id3,
    /// A WAV's `LIST/INFO` chunk.
    #[cfg_attr(not(feature = "wav"), allow(dead_code))]
    Info,
}

/// Where a tag field is written back: its block and four-character id.
///
/// The key holds none of the field's content, so it can name the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TagKey {
    /// The block the field is in.
    pub(crate) block: Block,
    /// The ID3v2.4 frame id (`TPE1`, `COMM`) or `LIST/INFO` chunk id (`IART`).
    pub(crate) id: [u8; 4],
    /// The language of an ID3v2 comment or lyrics frame.
    pub(crate) language: Option<[u8; 3]>,
}

impl TagKey {
    /// The key of the plain field `id` of `block`.
    pub(crate) fn new(block: Block, id: [u8; 4]) -> Self {
        Self {
            block,
            id,
            language: None,
        }
    }

    /// The name the field goes by: its id (`TPE1`, `TXXX`).
    pub(crate) fn name(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.id)
    }

    /// Whether the field holds a date: an ID3v2.4 timestamp
    /// (`yyyy[-MM[-dd[THH[:mm[:ss]]]]]`), or a `LIST/INFO` creation date
    /// (`YYYY[-MM[-DD]]`).
    pub(crate) fn holds_date(&self) -> bool {
        match self.block {
            Block::Id3 => id3::is_timestamp(&self.id),
            Block::Info => self.id == *b"ICRD",
        }
    }

    /// What the field's value is, when its block and id say.
    pub(crate) fn label(&self) -> Option<LabelRef> {
        let label = match self.block {
            Block::Id3 => id3::label(&self.id),
            #[cfg(feature = "wav")]
            Block::Info => wav::label(&self.id),
            #[cfg(not(feature = "wav"))]
            Block::Info => None,
        };
        label.map(LabelRef::from)
    }
}

/// What the `format` clip `bytes` carries beside its samples: its tags'
/// fields, read when `read_fields` and else counted, and its other tag items.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if the bytes are not the container `format`
/// names or a tag block overruns it, or [`ErrorKind::CapabilityUnavailable`] if
/// this build has no codec for `format`.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
/// [`ErrorKind::CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
pub(crate) fn untag(bytes: &[u8], format: AudioFormat, read_fields: bool) -> Result<Untagged> {
    let untagged = Untagged::new(read_fields);
    match format {
        #[cfg(feature = "wav")]
        AudioFormat::Wav => wav::untag(bytes, untagged),
        #[cfg(feature = "mp3")]
        AudioFormat::Mp3 => mp3::untag(bytes, untagged),
        #[allow(unreachable_patterns)]
        _ => {
            let _ = (bytes, untagged);
            Err(unavailable(format))
        }
    }
}

/// `clip`, a `format` clip with no tags, carrying `fields`, and the fields it
/// carries as they read back: an MP3 behind an ID3v2.4 tag, a WAV with a
/// `LIST/INFO` chunk and an `id3 ` chunk after its samples. A field that reads
/// back as nothing is left out; with no field left, the clip is as it is.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if the fields are too large for the tag to
/// describe, or [`ErrorKind::CapabilityUnavailable`] if this build has no codec
/// for `format`.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
/// [`ErrorKind::CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
pub(crate) fn retag(
    clip: Bytes,
    format: AudioFormat,
    fields: Vec<TagField>,
) -> Result<(Bytes, Vec<TagField>)> {
    let fields: Vec<_> = fields.into_iter().filter_map(TagField::canonical).collect();
    if fields.is_empty() {
        return Ok((clip, fields));
    }
    let capacity = clip.len() + 32 + fields.iter().map(written_len).sum::<usize>();
    let mut out = Vec::with_capacity(capacity);
    let written = match format {
        #[cfg(feature = "wav")]
        AudioFormat::Wav => wav::retag(&clip, fields, &mut out)?,
        #[cfg(feature = "mp3")]
        AudioFormat::Mp3 => {
            id3::write(&fields, &mut out)?;
            out.extend_from_slice(&clip);
            fields
        }
        #[allow(unreachable_patterns)]
        _ => return Err(unavailable(format)),
    };
    Ok((out.into(), written))
}

/// About the bytes `field` takes up written: its text, and a frame or chunk
/// header.
fn written_len(field: &TagField) -> usize {
    let description = field.description.as_ref().map_or(0, String::len);
    let values: usize = field.values.iter().map(|value| value.len() + 1).sum();
    16 + description + values
}

/// The error for a `format` this build has no codec for.
fn unavailable(format: AudioFormat) -> Error {
    Error::capability_unavailable(format!("no codec for {format:?} in this build"))
}

/// Whether `id` is a tag field id: uppercase letters or digits.
fn is_field_id(id: &[u8]) -> bool {
    id.iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// The big-endian integer `bytes` (at most eight) hold.
fn be(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |n, &b| (n << 8) | usize::from(b))
}

/// The little-endian integer `bytes` (at most eight) hold.
fn le(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .rev()
        .fold(0, |n, &b| (n << 8) | usize::from(b))
}

/// ISO-8859-1, each byte of which is the character of its value.
mod latin1 {
    /// `bytes` decoded from ISO-8859-1, which every byte reads in.
    pub(super) fn decode(bytes: &[u8]) -> String {
        bytes.iter().copied().map(char::from).collect()
    }

    /// `text` in ISO-8859-1, or `None` when it lacks one of its characters.
    #[cfg(feature = "wav")]
    pub(super) fn encode(text: &str) -> Option<Vec<u8>> {
        text.chars().map(|c| u8::try_from(c).ok()).collect()
    }
}

#[cfg(test)]
mod tests {
    use elide_core::entity::builtins;

    use super::*;

    fn field(id: &[u8; 4], description: Option<&str>, values: &[&str]) -> TagField {
        TagField {
            key: TagKey::new(Block::Id3, *id),
            description: description.map(str::to_owned),
            values: values.iter().map(|&value| value.to_owned()).collect(),
            latin1: false,
        }
    }

    #[test]
    fn a_field_is_named_by_its_id_alone() {
        assert_eq!(TagKey::new(Block::Id3, *b"TPE1").name(), "TPE1");
        assert_eq!(TagKey::new(Block::Id3, *b"TXXX").name(), "TXXX");
    }

    #[test]
    fn what_reads_back_as_nothing_is_dropped() {
        let canonical = |field: TagField| field.canonical();
        assert_eq!(
            canonical(field(b"TPE1", None, &["Jane\0\0", "", "John"])),
            Some(field(b"TPE1", None, &["Jane", "John"]))
        );
        assert_eq!(canonical(field(b"TPE2", None, &["\0"])), None);
        assert_eq!(
            canonical(field(b"TXXX", Some("a\0b"), &[])),
            Some(field(b"TXXX", Some("ab"), &[]))
        );
        assert_eq!(canonical(field(b"COMM", Some(""), &[""])), None);
    }

    #[test]
    fn a_field_is_labelled_by_its_block_and_id() {
        let label = |block, id: &[u8; 4]| TagKey::new(block, *id).label();
        let person = Some(LabelRef::from(&*builtins::PERSON_NAME));
        assert_eq!(label(Block::Id3, b"TPE1"), person);
        assert_eq!(
            label(Block::Id3, b"TDRC"),
            Some(LabelRef::from(&*builtins::DATE_TIME))
        );
        assert_eq!(
            label(Block::Id3, b"TSSE"),
            Some(LabelRef::from(&*builtins::PRODUCT))
        );
        assert_eq!(label(Block::Id3, b"TCON"), None);
        // An INFO id read in an ID3v2 tag is no ID3v2 field.
        assert_eq!(label(Block::Id3, b"IART"), None);
        #[cfg(feature = "wav")]
        {
            assert_eq!(label(Block::Info, b"IART"), person);
            assert_eq!(
                label(Block::Info, b"ICMT"),
                Some(LabelRef::from(&*builtins::COMMUNICATIONS_CONTENT))
            );
            assert_eq!(label(Block::Info, b"TPE1"), None);
        }
    }
}
