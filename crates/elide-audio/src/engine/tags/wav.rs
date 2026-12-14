//! WAV tags: every chunk but the ones that play the clip is removed.
//!
//! The chunks of a `LIST/INFO` list are read field by field, and the frames of
//! an `id3 ` (or `ID3 `) chunk as an MP3's ID3v2 tag's are.

use std::borrow::Cow;
use std::ops::Range;
use std::{iter, str};

use bytes::Bytes;
use elide_core::entity::{Label, builtins};
use elide_core::{Error, Result};

use super::{Block, TagField, TagKey, Untagged, id3, is_field_id, latin1, le};

/// The chunks of a WAV kept by the strip: the format description, the sample
/// count of a compressed stream, and the samples themselves.
const PLAYBACK_CHUNKS: [&[u8; 4]; 3] = [b"fmt ", b"fact", b"data"];

/// The padding chunks a WAV writer reserves space with. They hold no metadata
/// of their own, but can keep stale bytes from an earlier edit, so they are
/// stripped and counted apart from the tags.
const PADDING_CHUNKS: [&[u8; 4]; 3] = [b"JUNK", b"PAD ", b"FLLR"];

/// What the WAV `bytes` carry beside the chunks that play them, read into
/// `into`; an error if they are no RIFF `WAVE` file or a chunk overruns it.
///
/// The chunks are the RIFF form's, up to the end its size declares (the file's,
/// when it declares more); bytes past it are no chunk and count as one item. A
/// playback chunk's pad byte that is not zero is counted as padding.
pub(super) fn untag(bytes: &[u8], mut into: Untagged) -> Result<Untagged> {
    if bytes.len() < 12 || !bytes.starts_with(b"RIFF") || &bytes[8..12] != b"WAVE" {
        return Err(Error::malformed("not a RIFF WAVE file"));
    }
    let form = form_end(bytes);
    into.unread += usize::from(form < bytes.len());
    for chunk in chunks(&bytes[..form], 12) {
        let chunk = chunk?;
        if PLAYBACK_CHUNKS.contains(&&chunk.id) {
            into.padding += usize::from(chunk.pad().is_some_and(|pad| bytes[pad] != 0));
            match into.kept.last_mut() {
                Some(last) if last.end == chunk.span.start => last.end = chunk.span.end,
                _ => into.kept.push(chunk.span),
            }
        } else if PADDING_CHUNKS.contains(&&chunk.id) {
            into.padding += 1;
        } else if let (b"LIST", Some(info)) = (&chunk.id, chunk.data.strip_prefix(b"INFO")) {
            read_info(info, &mut into);
        } else if &chunk.id == b"id3 " || &chunk.id == b"ID3 " {
            read_id3(chunk.data, &mut into);
        } else {
            into.unread += 1;
        }
    }
    // The fields in the order they are written back: `LIST/INFO` first.
    into.fields
        .sort_by_key(|field| field.key.block == Block::Id3);
    Ok(into)
}

/// Where the RIFF form of the WAV `bytes` ends: past the size its header
/// declares, or at the end of the file when that runs past it.
fn form_end(bytes: &[u8]) -> usize {
    le(&bytes[4..8]).saturating_add(8).min(bytes.len())
}

/// The WAV `bytes` with only their `kept` chunks, each pad byte zero: `bytes`
/// itself when they hold nothing else.
pub(super) fn body(bytes: Bytes, kept: &[Range<usize>]) -> Result<Bytes> {
    let whole = matches!(kept, [all] if *all == (12..bytes.len()));
    if whole && le(&bytes[4..8]) == bytes.len() - 8 && dirty_pads(&bytes).next().is_none() {
        return Ok(bytes);
    }
    let len = kept.iter().map(ExactSizeIterator::len).sum::<usize>();
    let mut out = Vec::with_capacity(12 + len);
    out.extend_from_slice(b"RIFF\0\0\0\0WAVE");
    for range in kept {
        out.extend_from_slice(&bytes[range.clone()]);
    }
    set_size(&mut out, 0)?;
    for pad in dirty_pads(&out).collect::<Vec<_>>() {
        out[pad] = 0;
    }
    Ok(out.into())
}

/// Where the pad bytes of the chunks of the WAV `bytes` that are not zero lie.
fn dirty_pads(bytes: &[u8]) -> impl Iterator<Item = usize> {
    (chunks(bytes, 12).map_while(Result::ok))
        .filter_map(|chunk| chunk.pad())
        .filter(|&pad| bytes[pad] != 0)
}

/// One RIFF chunk: its id, its data, and the bytes it takes up.
struct Chunk<'a> {
    id: [u8; 4],
    data: &'a [u8],
    span: Range<usize>,
}

impl Chunk<'_> {
    /// Where its pad byte lies, when it has one.
    fn pad(&self) -> Option<usize> {
        (self.span.len() > 8 + self.data.len()).then(|| self.span.end - 1)
    }
}

/// The chunks of `bytes` from `at` on, each spanning its pad byte (which the
/// last may lack), ended by an error at one that runs past them.
fn chunks(bytes: &[u8], mut at: usize) -> impl Iterator<Item = Result<Chunk<'_>>> {
    iter::from_fn(move || {
        if at >= bytes.len() {
            return None;
        }
        let header = at.checked_add(8).and_then(|end| bytes.get(at..end));
        let chunk = header.and_then(|header| {
            let size = le(&header[4..8]);
            let end = (at + 8).checked_add(size)?;
            Some(Chunk {
                id: header[..4].try_into().ok()?,
                data: bytes.get(at + 8..end)?,
                // The last chunk may lack its pad byte.
                span: at..(end + size % 2).min(bytes.len()),
            })
        });
        at = chunk.as_ref().map_or(bytes.len(), |chunk| chunk.span.end);
        Some(chunk.ok_or_else(|| Error::malformed("WAV chunk overruns the file")))
    })
}

/// Read the chunks of a `LIST/INFO` list, `info` past its list type, into
/// `into`.
///
/// What is left of the list at a chunk that is no field or runs past it counts
/// as one item.
fn read_info(info: &[u8], into: &mut Untagged) {
    for chunk in chunks(info, 0) {
        let Some(chunk) = chunk.ok().filter(|chunk| is_field_id(&chunk.id)) else {
            into.unread += 1;
            break;
        };
        let field = (into.read_fields)
            .then(|| info_field(chunk.id, chunk.data))
            .flatten();
        match field {
            Some(field) => into.fields.push(field),
            None => into.unread += 1,
        }
    }
}

/// The field the INFO chunk `id` holds in `data`: its text read as UTF-8 when
/// it is, else as ISO-8859-1, which every byte reads in.
fn info_field(id: [u8; 4], data: &[u8]) -> Option<TagField> {
    let (value, latin1) = match str::from_utf8(data) {
        Ok(text) => (text.to_owned(), false),
        Err(_) => (latin1::decode(data), true),
    };
    TagField {
        key: TagKey::new(Block::Info, id),
        description: None,
        values: vec![value],
        latin1,
    }
    .canonical()
}

/// Read the ID3v2 tag an `id3 ` chunk's `data` holds into `into`. Bytes the
/// chunk holds past the tag are padding when any is not zero.
fn read_id3(data: &[u8], into: &mut Untagged) {
    match id3::tag_len(data).filter(|&len| len <= data.len()) {
        Some(len) => {
            id3::read(&data[..len], into);
            into.padding += usize::from(data[len..].iter().any(|&b| b != 0));
        }
        None => into.unread += 1,
    }
}

/// What the `LIST/INFO` chunk `id` holds, when its id says.
pub(super) fn label(id: &[u8; 4]) -> Option<&'static Label> {
    let label = match id {
        // Artist, commissioner, engineer, technician.
        b"IART" | b"ICMS" | b"IENG" | b"ITCH" => &builtins::PERSON_NAME,
        // Creation date.
        b"ICRD" => &builtins::DATE_TIME,
        // Title, product (album), subject, comment.
        b"INAM" | b"IPRD" | b"ISBJ" | b"ICMT" => &builtins::COMMUNICATIONS_CONTENT,
        // Software.
        b"ISFT" => &builtins::PRODUCT,
        _ => return None,
    };
    Some(&**label)
}

/// `text` as an INFO chunk holds it, in ISO-8859-1 when it was read in it.
///
/// An INFO chunk declares no encoding, so a value read in ISO-8859-1 is
/// written back in it and keeps its bytes when no redaction changed it. It is
/// written in UTF-8 when ISO-8859-1 lacks one of its characters (a
/// replacement's), or when its bytes would read back as UTF-8, as they then
/// would.
fn encode_info(text: &str, latin1: bool) -> Cow<'_, [u8]> {
    if latin1
        && let Some(bytes) = latin1::encode(text)
        && str::from_utf8(&bytes).is_err()
    {
        return Cow::Owned(bytes);
    }
    Cow::Borrowed(text.as_bytes())
}

/// Append the untagged WAV `clip` to `out` with `fields` after its samples (a
/// `LIST/INFO` chunk of the INFO ones, each a NUL-terminated string, and an
/// `id3 ` chunk of the ID3v2 ones), and return the fields as they read back.
pub(super) fn retag(
    clip: &[u8],
    fields: Vec<TagField>,
    out: &mut Vec<u8>,
) -> Result<Vec<TagField>> {
    if clip.len() < 12 {
        return Err(Error::malformed("not a RIFF WAVE file"));
    }
    let riff = out.len();
    out.extend_from_slice(clip);
    // A chunk starts on an even offset, whether or not the last one was
    // padded to one.
    out.resize(out.len().next_multiple_of(2), 0);
    let (info, id3): (Vec<_>, Vec<_>) =
        (fields.into_iter()).partition(|field| field.key.block == Block::Info);
    let mut written = Vec::with_capacity(info.len() + id3.len());
    if !info.is_empty() {
        chunk(out, b"LIST", |out| {
            out.extend_from_slice(b"INFO");
            for field in &info {
                let text = field.values.join("\0");
                let text = encode_info(&text, field.latin1);
                written.extend(info_field(field.key.id, &text));
                chunk(out, &field.key.id, |out| {
                    out.extend_from_slice(&text);
                    out.push(0);
                    Ok(())
                })?;
            }
            Ok(())
        })?;
    }
    if !id3.is_empty() {
        chunk(out, b"id3 ", |out| id3::write(&id3, out))?;
        written.extend(id3);
    }
    set_size(out, riff)?;
    Ok(written)
}

/// Append a chunk `id` to `out`, of the data `data` appends, padded to an even
/// length.
fn chunk(
    out: &mut Vec<u8>,
    id: &[u8; 4],
    data: impl FnOnce(&mut Vec<u8>) -> Result<()>,
) -> Result<()> {
    let at = out.len();
    out.extend_from_slice(id);
    out.extend([0; 4]);
    data(out)?;
    set_size(out, at)?;
    out.resize(out.len().next_multiple_of(2), 0);
    Ok(())
}

/// Set the size of the chunk at `at` in `out` to the bytes after its header.
fn set_size(out: &mut [u8], at: usize) -> Result<()> {
    let size = u32::try_from(out.len() - at - 8)
        .map_err(|_| Error::malformed("WAV larger than a RIFF file can describe"))?;
    out[at + 4..at + 8].copy_from_slice(&size.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tags::id3::build;

    /// A RIFF chunk: id, little-endian size, data, pad byte when odd.
    fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        super::chunk(&mut out, id, |out| {
            out.extend_from_slice(data);
            Ok(())
        })
        .unwrap();
        out
    }

    /// A RIFF WAVE file of `chunks`.
    fn wav(chunks: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        out.extend(chunks.concat());
        set_size(&mut out, 0).unwrap();
        out
    }

    /// What `untag` finds in `bytes`, and their chunks once it is removed.
    fn strip(bytes: &[u8]) -> Result<(Untagged, Bytes)> {
        let untagged = untag(bytes, Untagged::new(true))?;
        let body = body(Bytes::copy_from_slice(bytes), &untagged.kept)?;
        Ok((untagged, body))
    }

    /// An INFO field `id` reading `value`, in ISO-8859-1 when `latin1`.
    fn info(id: &[u8; 4], latin1: bool, value: &str) -> TagField {
        TagField {
            key: TagKey::new(Block::Info, *id),
            description: None,
            values: vec![value.to_owned()],
            latin1,
        }
    }

    #[test]
    fn keeps_only_the_playback_chunks() {
        let fmt = chunk(b"fmt ", &[1; 16]);
        let data = chunk(b"data", &[2; 7]);
        let bytes = wav(&[
            fmt.clone(),
            chunk(b"LIST", b"INFOIART\x05\x00\x00\x00Jane\x00"),
            chunk(b"bext", b"originator Jane"),
            data.clone(),
            chunk(b"id3 ", b"ID3 tag"),
        ]);
        let (untagged, body) = strip(&bytes).unwrap();
        assert_eq!(body, wav(&[fmt, data]));
        assert_eq!(untagged.fields, [info(b"IART", false, "Jane")]);
        assert_eq!((untagged.unread, untagged.padding), (2, 0));
    }

    #[test]
    fn a_clip_with_nothing_to_strip_is_its_own_body() {
        let bytes = Bytes::from(wav(&[chunk(b"fmt ", &[1; 16]), chunk(b"data", &[2; 4])]));
        let untagged = untag(&bytes, Untagged::new(true)).unwrap();
        let body = body(bytes.clone(), &untagged.kept).unwrap();
        assert_eq!(body.as_ptr(), bytes.as_ptr());
    }

    #[test]
    fn reads_each_info_chunk_as_a_field() {
        let list = [
            b"INFO".to_vec(),
            chunk(b"INAM", b"Call\x00"),
            chunk(b"ICMT", b"caf\xE9"),
            chunk(b"ISFT", b"\x00"),
        ]
        .concat();
        let bytes = wav(&[chunk(b"fmt ", &[1; 16]), chunk(b"LIST", &list)]);
        let (untagged, _) = strip(&bytes).unwrap();
        assert_eq!(
            untagged.fields,
            [
                info(b"INAM", false, "Call"),
                info(b"ICMT", true, "caf\u{e9}")
            ]
        );
        // The empty software chunk is a field with no value.
        assert_eq!(untagged.unread, 1);
    }

    #[test]
    fn a_list_of_another_type_is_not_read() {
        let bytes = wav(&[
            chunk(b"fmt ", &[1; 16]),
            chunk(b"LIST", b"adtllabl\x05\x00\x00\x00Jane\x00"),
        ]);
        let (untagged, _) = strip(&bytes).unwrap();
        assert!(untagged.fields.is_empty());
        assert_eq!(untagged.unread, 1);
    }

    #[test]
    fn an_info_chunk_past_its_list_ends_the_read() {
        let list = [
            b"INFO".to_vec(),
            chunk(b"IART", b"Jane"),
            b"ICMT\xFF\x00".to_vec(),
        ]
        .concat();
        let (untagged, _) = strip(&wav(&[chunk(b"LIST", &list)])).unwrap();
        assert_eq!((untagged.fields.len(), untagged.unread), (1, 1));
    }

    #[test]
    fn written_fields_read_back() {
        let fmt = chunk(b"fmt ", &[1; 16]);
        // An odd data chunk written without its pad byte.
        let clip = wav(&[fmt, b"data\x03\x00\x00\x00abc".to_vec()]);
        let fields = vec![
            TagField {
                key: TagKey::new(Block::Id3, *b"TPE1"),
                ..info(b"TPE1", false, "Jane")
            },
            info(b"IART", false, "J\u{f6}rg"),
            info(b"ICMT", true, "caf\u{e9}"),
        ];
        let mut out = Vec::new();
        let written = retag(&clip, fields, &mut out).unwrap();
        assert!(out.windows(4).any(|w| w == b"caf\xE9"));
        let (untagged, _) = strip(&out).unwrap();
        assert_eq!(untagged.fields, written);
        assert_eq!(written[0], info(b"IART", false, "J\u{f6}rg"));
        assert_eq!((untagged.unread, untagged.padding), (0, 0));
    }

    #[test]
    fn a_latin1_value_is_written_as_it_reads_back() {
        let written = |value: &str| {
            let mut out = Vec::new();
            let clip = wav(&[chunk(b"fmt ", &[1; 16])]);
            retag(&clip, vec![info(b"ICMT", true, value)], &mut out).unwrap()
        };
        // A value ISO-8859-1 cannot hold whole is UTF-8; one it can keeps it.
        assert_eq!(
            written("\u{e9}\u{2192}"),
            [info(b"ICMT", false, "\u{e9}\u{2192}")]
        );
        assert_eq!(written("caf\u{e9}"), [info(b"ICMT", true, "caf\u{e9}")]);
        // ASCII, and bytes that would read as other UTF-8 text, are UTF-8.
        assert_eq!(written("ab"), [info(b"ICMT", false, "ab")]);
        assert_eq!(
            written("\u{c3}\u{a9}"),
            [info(b"ICMT", false, "\u{c3}\u{a9}")]
        );
    }

    #[test]
    fn an_id3_chunk_is_read_as_an_id3_tag() {
        let tag = build::tag(4, 0, &build::frame(4, b"TPE1", 0, b"\x03Jane"));
        let mut stale = tag.clone();
        stale.extend(b"old");
        let bytes = wav(&[
            chunk(b"fmt ", &[1; 16]),
            chunk(b"ID3 ", &tag),
            chunk(b"id3 ", &stale),
            chunk(b"id3 ", b"not a tag"),
        ]);
        let (untagged, _) = strip(&bytes).unwrap();
        // The second tag's artist replaces the first's.
        assert_eq!(untagged.fields.len(), 1);
        assert_eq!((untagged.unread, untagged.padding), (2, 1));
    }

    #[test]
    fn a_last_odd_chunk_may_miss_its_pad_byte() {
        let fmt = chunk(b"fmt ", &[1; 16]);
        let bytes = wav(&[fmt.clone(), b"data\x03\x00\x00\x00abc".to_vec()]);
        assert_eq!(strip(&bytes).unwrap().1, bytes);
        // One that runs past the file by more than its pad byte is refused.
        let bytes = wav(&[fmt, b"data\x04\x00\x00\x00abc".to_vec()]);
        assert!(strip(&bytes).is_err());
    }

    #[test]
    fn bytes_past_the_riff_form_are_stripped_and_counted() {
        let fmt = chunk(b"fmt ", &[1; 16]);
        let data = chunk(b"data", &[2; 4]);
        let clip = wav(&[fmt, data]);
        let mut bytes = clip.clone();
        bytes.extend(chunk(b"data", b"Jane Roe"));
        let (untagged, body) = strip(&bytes).unwrap();
        assert_eq!((body, untagged.unread), (clip.into(), 1));
    }

    #[test]
    fn a_kept_chunks_pad_byte_is_zeroed() {
        let fmt = chunk(b"fmt ", &[1; 16]);
        let data = chunk(b"data", b"abc");
        let clean = wav(&[fmt.clone(), data.clone()]);
        let mut dirty = data;
        *dirty.last_mut().unwrap() = b'J';
        let bytes = wav(&[fmt, dirty]);
        let (untagged, body) = strip(&bytes).unwrap();
        assert_eq!((&body[..], untagged.padding), (&clean[..], 1));
        assert_eq!(untag(&body, Untagged::new(true)).unwrap().padding, 0);
    }

    #[test]
    fn padding_is_stripped_and_counted_apart_from_tags() {
        let fmt = chunk(b"fmt ", &[1; 16]);
        let data = chunk(b"data", &[2; 4]);
        let bytes = wav(&[
            fmt.clone(),
            chunk(b"JUNK", b"stale bytes from an earlier save"),
            data.clone(),
        ]);
        let (untagged, body) = strip(&bytes).unwrap();
        assert_eq!(body, wav(&[fmt, data]));
        assert_eq!((untagged.unread, untagged.padding), (0, 1));
    }

    #[test]
    fn rejects_a_chunk_that_overruns_the_file() {
        let bytes = wav(&[chunk(b"fmt ", &[1; 16]), b"data\xFF\x00\x00\x00".to_vec()]);
        assert!(strip(&bytes).is_err());
        assert!(strip(b"not a wav").is_err());
    }
}
