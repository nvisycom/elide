//! ID3v2 tags: read any version's text fields as v2.4's, and write v2.4.
//!
//! A field is a text frame (`TIT2`, `TPE1`, a user-defined `TXXX`), a comment
//! (`COMM`), or unsynchronised lyrics (`USLT`), read under its v2.4 id: a v2.2
//! frame's three-character id as its v2.3 one (`TP1` as `TPE1`); v2.3's year,
//! date, and time (`TYER`, `TDAT`, `TIME`) as one recording timestamp (`TDRC`,
//! `2020-05-04T10:30`) as far as they read as one, its recording dates (`TRDA`)
//! as that timestamp when nothing else gives it, and its original release year
//! (`TORY`) as `TDOR`. A v2.3 frame v2.4 has no place for (a size, a second
//! year, a date no year reads with) is counted, as is every frame that is no
//! field.

use std::borrow::Cow;

use elide_core::entity::{Label, builtins};
use elide_core::{Error, Result};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

use super::{Block, TagField, TagKey, Untagged, be, is_field_id, latin1};

/// The length of an ID3v2 tag header, and of a v2.3 or v2.4 frame header.
const HEADER_LEN: usize = 10;

/// The length of the ID3v2 tag opening `bytes`, its footer included, or
/// `None` when they open with none. A size that is not syncsafe overruns any
/// file.
pub(super) fn tag_len(bytes: &[u8]) -> Option<usize> {
    let header = bytes.get(..HEADER_LEN).filter(|h| h.starts_with(b"ID3"))?;
    Some(syncsafe(&header[6..]).map_or(usize::MAX, |len| HEADER_LEN + len + footer_len(header[5])))
}

/// The length of the footer a tag with header `flags` closes with.
fn footer_len(flags: u8) -> usize {
    if flags & 0x10 != 0 { HEADER_LEN } else { 0 }
}

/// Read the ID3v2 `tag` (its header included) into `into`: its fields, the
/// frames that are none, and stale bytes in its padding.
///
/// What is left of the tag at a frame that does not parse counts as one item.
/// A field an earlier tag read is replaced by the same frame of this one (an
/// update tag appended to a file), and counted.
pub(super) fn read(tag: &[u8], into: &mut Untagged) {
    let from = into.fields.len();
    if read_frames(tag, into).is_none() {
        into.unread += 1;
    }
    let fields = into.fields.split_off(from);
    let version = tag.get(3).copied().unwrap_or_default();
    let fields = to_v2_4(version, fields, &mut into.unread);
    let before = into.fields.len();
    (into.fields).retain(|earlier| !fields.iter().any(|later| earlier.is_same_frame(later)));
    into.unread += before - into.fields.len();
    into.fields.extend(fields);
}

impl TagField {
    /// Whether it and `other` are the same ID3 frame, of which a tag holds
    /// one: a text frame by its id, a user-defined text frame by its
    /// description, a comment or lyrics by its language and description.
    fn is_same_frame(&self, other: &Self) -> bool {
        self.key == other.key
            && self.key.block == Block::Id3
            && match &self.key.id {
                b"TXXX" | b"COMM" | b"USLT" => self.description == other.description,
                [b'T', ..] => true,
                _ => false,
            }
    }
}

/// Read the frames of `tag` into `into`; `None` at the first that does not
/// parse.
fn read_frames(tag: &[u8], into: &mut Untagged) -> Option<()> {
    let end = tag_len(tag).filter(|&len| len <= tag.len())? - footer_len(tag[5]);
    let (version, flags) = (tag[3], tag[5]);
    // A v2.2 tag flagged compressed names no scheme it is compressed in.
    if !(2..=4).contains(&version) || version == 2 && flags & 0x40 != 0 {
        return None;
    }
    let body = &tag[HEADER_LEN..end];
    // A v2.2 or v2.3 tag is unsynchronised as a whole; a v2.4 tag frame by
    // frame.
    let body: Cow<'_, [u8]> = if version < 4 && flags & 0x80 != 0 {
        Cow::Owned(resync(body))
    } else {
        Cow::Borrowed(body)
    };
    let mut at = frames_start(version, flags, &body)?;
    while at < body.len() {
        let rest = &body[at..];
        if rest[0] == 0 {
            // Padding: zeros, unless an earlier save left its bytes there.
            into.padding += usize::from(rest.iter().any(|&b| b != 0));
            break;
        }
        let frame = Frame::parse(version, rest)?;
        let field = (frame.id)
            .filter(|_| into.read_fields)
            .and_then(|id| field(id, &payload(version, frame.flags, frame.data)?));
        match field {
            Some(field) => into.fields.push(field),
            None => into.unread += 1,
        }
        at += frame.len;
    }
    Some(())
}

/// One frame of a tag, as its header describes it.
struct Frame<'a> {
    /// Its v2.3 or v2.4 id; `None` for a v2.2 frame no such id maps from.
    id: Option<[u8; 4]>,
    /// Its format flags (a v2.2 frame has none).
    flags: u8,
    /// Its data, past the header.
    data: &'a [u8],
    /// The bytes it takes up, header and data.
    len: usize,
}

impl<'a> Frame<'a> {
    /// The frame of a `version` tag opening `bytes`, or `None` when its header
    /// is not one or it runs past them.
    fn parse(version: u8, bytes: &'a [u8]) -> Option<Self> {
        // A v2.2 header is a three-character id and a three-byte size; a later
        // one a four-character id, a four-byte size, and two bytes of flags.
        let (id_len, header_len) = if version == 2 {
            (3, 6)
        } else {
            (4, HEADER_LEN)
        };
        let header = bytes.get(..header_len)?;
        let (id, size) = (&header[..id_len], &header[id_len..2 * id_len]);
        if !is_field_id(id) {
            return None;
        }
        let len = if version == 4 {
            syncsafe(size)?
        } else {
            be(size)
        };
        let end = header_len.checked_add(len)?;
        Some(Self {
            id: if version == 2 {
                v2_2_id(id)
            } else {
                id.try_into().ok()
            },
            flags: if version == 2 { 0 } else { header[9] },
            data: bytes.get(header_len..end)?,
            len: end,
        })
    }
}

/// The v2.3 id of the v2.2 text, involved people, comment, or lyrics frame
/// `id`, or `None` for any other frame.
fn v2_2_id(id: &[u8]) -> Option<[u8; 4]> {
    let id = match id {
        b"TT1" => b"TIT1",
        b"TT2" => b"TIT2",
        b"TT3" => b"TIT3",
        b"TP1" => b"TPE1",
        b"TP2" => b"TPE2",
        b"TP3" => b"TPE3",
        b"TP4" => b"TPE4",
        b"TCM" => b"TCOM",
        b"TXT" => b"TEXT",
        b"TAL" => b"TALB",
        b"TOT" => b"TOAL",
        b"TOA" => b"TOPE",
        b"TOL" => b"TOLY",
        b"TOR" => b"TORY",
        b"TYE" => b"TYER",
        b"TDA" => b"TDAT",
        b"TIM" => b"TIME",
        b"TRD" => b"TRDA",
        b"TSI" => b"TSIZ",
        b"TRK" => b"TRCK",
        b"TPA" => b"TPOS",
        b"TCO" => b"TCON",
        b"TEN" => b"TENC",
        b"TSS" => b"TSSE",
        b"TCR" => b"TCOP",
        b"TPB" => b"TPUB",
        b"TBP" => b"TBPM",
        b"TKE" => b"TKEY",
        b"TLA" => b"TLAN",
        b"TLE" => b"TLEN",
        b"TMT" => b"TMED",
        b"TFT" => b"TFLT",
        b"TRC" => b"TSRC",
        b"TDY" => b"TDLY",
        b"TXX" => b"TXXX",
        b"IPL" => b"IPLS",
        b"COM" => b"COMM",
        b"ULT" => b"USLT",
        _ => return None,
    };
    Some(*id)
}

/// Where the frames of a tag's `body` start: past its extended header, when
/// `flags` say it has one.
fn frames_start(version: u8, flags: u8, body: &[u8]) -> Option<usize> {
    if flags & 0x40 == 0 {
        return Some(0);
    }
    let size = body.get(..4)?;
    // A v2.3 extended header's size leaves out its own four bytes; a v2.4
    // one's is syncsafe and takes them in.
    let len = match version {
        3 => be(size).checked_add(4)?,
        _ => syncsafe(size)?,
    };
    (len <= body.len()).then_some(len)
}

/// A frame's `data` as its content reads, past what its format `flags` add:
/// a grouping id, a data length, unsynchronisation. `None` for a compressed or
/// encrypted frame, whose content cannot be read in place.
fn payload(version: u8, flags: u8, data: &[u8]) -> Option<Cow<'_, [u8]>> {
    let (compressed, encrypted, grouped) = match version {
        3 => (0x80, 0x40, 0x20),
        _ => (0x08, 0x04, 0x40),
    };
    if flags & (compressed | encrypted) != 0 {
        return None;
    }
    let mut data = data;
    if flags & grouped != 0 {
        data = data.get(1..)?;
    }
    if version == 4 {
        if flags & 0x01 != 0 {
            data = data.get(4..)?;
        }
        if flags & 0x02 != 0 {
            return Some(Cow::Owned(resync(data)));
        }
    }
    Some(Cow::Borrowed(data))
}

/// The field the frame `id` holds in `data`, or `None` for a frame that is no
/// field, one whose text does not decode, or one that reads as nothing.
fn field(id: [u8; 4], data: &[u8]) -> Option<TagField> {
    let (&encoding, rest) = data.split_first()?;
    let mut key = TagKey::new(Block::Id3, id);
    let (description, text) = match &id {
        b"TXXX" => described(encoding, rest)?,
        b"COMM" | b"USLT" => {
            let (language, rest) = rest.split_at_checked(3)?;
            // A language that is no ISO 639-2 code is written back as unknown.
            key.language = Some(match language.iter().all(u8::is_ascii_alphabetic) {
                true => language.try_into().ok()?,
                false => *b"XXX",
            });
            described(encoding, rest)?
        }
        // v2.3's involved people are text, its role and name pairs a list.
        b"IPLS" | [b'T', ..] => (None, rest),
        _ => return None,
    };
    let mut values = Vec::new();
    let mut text = text;
    while let Some((value, rest)) = terminated(encoding, text) {
        values.push(decode(encoding, value)?);
        text = rest;
    }
    values.push(decode(encoding, text)?);
    TagField {
        key,
        description,
        values,
        latin1: false,
    }
    .canonical()
}

/// The description opening `bytes` in `encoding`, and the text after it.
fn described(encoding: u8, bytes: &[u8]) -> Option<(Option<String>, &[u8])> {
    let (description, text) = terminated(encoding, bytes)?;
    Some((Some(decode(encoding, description)?), text))
}

/// `bytes` split at the first terminator of `encoding` (two bytes in UTF-16,
/// else one): the string before it, and what follows. `None` when there is
/// none.
fn terminated(encoding: u8, bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let unit = if matches!(encoding, 1 | 2) { 2 } else { 1 };
    let at = bytes
        .chunks(unit)
        .position(|c| c.len() == unit && c.iter().all(|&b| b == 0))?
        * unit;
    Some((&bytes[..at], &bytes[at + unit..]))
}

/// `bytes` decoded in the ID3v2 text `encoding`: ISO-8859-1, UTF-16 behind a
/// byte-order mark, UTF-16BE, or UTF-8. `None` for an unknown encoding or
/// bytes that do not decode.
fn decode(encoding: u8, bytes: &[u8]) -> Option<String> {
    let (encoding, bytes): (&'static Encoding, _) = match (encoding, bytes) {
        (0, _) => return Some(latin1::decode(bytes)),
        (1, [0xFE, 0xFF, rest @ ..]) => (UTF_16BE, rest),
        (1, [0xFF, 0xFE, rest @ ..]) => (UTF_16LE, rest),
        // A writer that leaves the byte-order mark out writes little-endian.
        (1, _) => (UTF_16LE, bytes),
        (2, _) => (UTF_16BE, bytes),
        (3, _) => (UTF_8, bytes),
        _ => return None,
    };
    let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
    Some(text.into_owned())
}

/// `bytes` with unsynchronisation undone: the zero byte inserted after every
/// `0xFF` dropped.
fn resync(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut after_ff = false;
    for &b in bytes {
        if !(after_ff && b == 0) {
            out.push(b);
        }
        after_ff = b == 0xFF;
    }
    out
}

/// `fields`, read from one tag of `version`, as ID3v2.4 holds them: v2.3's
/// dates and times merged into a timestamp, its original release year and
/// involved people moved to v2.4's frames, and its lists of people separated
/// by `/` split into values. Each frame left with no place in v2.4 is counted
/// in `unread`.
fn to_v2_4(version: u8, fields: Vec<TagField>, unread: &mut usize) -> Vec<TagField> {
    let digits = |field: &TagField| match field.values.as_slice() {
        [value] if value.len() == 4 && value.bytes().all(|b| b.is_ascii_digit()) => {
            Some(value.clone())
        }
        _ => None,
    };
    let first = |id: &[u8; 4]| fields.iter().find(|field| &field.key.id == id);
    // TDAT is the day and month (DDMM); TIME the hour and minute (HHMM).
    let date = first(b"TDAT").and_then(digits);
    let time = first(b"TIME").and_then(digits);
    let mut timestamp = first(b"TDRC").is_some();
    let from_year = !timestamp && first(b"TYER").is_some();
    let mut merged = 0;
    let mut out = Vec::with_capacity(fields.len());
    for mut field in fields {
        field.key.id = match &field.key.id {
            b"TYER" if !timestamp => {
                if let (Some(year), Some(date)) = (digits(&field), &date) {
                    let mut stamp = format!("{year}-{}-{}", &date[2..], &date[..2]);
                    merged += 1;
                    if let Some(time) = &time {
                        stamp.push_str(&format!("T{}:{}", &time[..2], &time[2..]));
                        merged += 1;
                    }
                    field.values = vec![stamp];
                }
                timestamp = true;
                *b"TDRC"
            }
            b"TRDA" if !from_year && !timestamp => {
                timestamp = true;
                *b"TDRC"
            }
            b"TORY" => *b"TDOR",
            b"IPLS" => *b"TIPL",
            // v2.4 separates the values of a list with NULs, so a slash in
            // its text is text.
            b"TCOM" | b"TEXT" | b"TOLY" | b"TOPE" | b"TPE1" if version < 4 => {
                field.values = (field.values.iter())
                    .flat_map(|value| value.split('/'))
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect();
                if field.values.is_empty() {
                    *unread += 1;
                    continue;
                }
                field.key.id
            }
            b"TYER" | b"TRDA" | b"TDAT" | b"TIME" | b"TSIZ" => {
                *unread += 1;
                continue;
            }
            id => *id,
        };
        out.push(field);
    }
    // The date and time a timestamp took in are no frame dropped.
    *unread -= merged;
    out
}

/// Whether the ID3v2.4 frame `id` holds a timestamp: a recording, release,
/// original release, encoding, or tagging time.
pub(super) fn is_timestamp(id: &[u8; 4]) -> bool {
    matches!(id, b"TDRC" | b"TDRL" | b"TDOR" | b"TDEN" | b"TDTG")
}

/// What the ID3v2.4 frame `id` holds, when its id says.
pub(super) fn label(id: &[u8; 4]) -> Option<&'static Label> {
    let label = match id {
        // Artists, band, conductor, remixer, composer, lyricist, original
        // artist and lyricist, file owner, involved people, musicians.
        b"TPE1" | b"TPE2" | b"TPE3" | b"TPE4" | b"TCOM" | b"TEXT" | b"TOPE" | b"TOLY" | b"TOWN"
        | b"TIPL" | b"TMCL" => &builtins::PERSON_NAME,
        _ if is_timestamp(id) => &builtins::DATE_TIME,
        // Titles, album, original album, set subtitle, comment, lyrics.
        b"TIT1" | b"TIT2" | b"TIT3" | b"TALB" | b"TOAL" | b"TSST" | b"COMM" | b"USLT" => {
            &builtins::COMMUNICATIONS_CONTENT
        }
        // Encoded by, encoder settings.
        b"TENC" | b"TSSE" => &builtins::PRODUCT,
        _ => return None,
    };
    Some(&**label)
}

/// Decode a 4-byte ID3v2 syncsafe integer (7 significant bits per byte), or
/// `None` when a byte has its high bit set.
pub(super) fn syncsafe(bytes: &[u8]) -> Option<usize> {
    bytes.iter().try_fold(0usize, |acc, &b| {
        (b & 0x80 == 0).then_some((acc << 7) | usize::from(b))
    })
}

/// `len` as a 4-byte ID3v2 syncsafe integer, or an error past 28 bits.
fn to_syncsafe(len: usize) -> Result<[u8; 4]> {
    if len >= 1 << 28 {
        return Err(Error::malformed("ID3v2 tag fields are too large"));
    }
    Ok([21, 14, 7, 0].map(|shift| (len >> shift) as u8 & 0x7F))
}

/// Append `fields` to `out` as an ID3v2.4 tag, each a frame of UTF-8 text.
///
/// A v2.4 frame declares its own encoding, so UTF-8 holds any text a field
/// was read in; a `LIST/INFO` chunk declares none, which is why it keeps the
/// encoding it was read in. An error if a size is too large to write.
pub(super) fn write(fields: &[TagField], out: &mut Vec<u8>) -> Result<()> {
    let tag = out.len();
    out.extend_from_slice(b"ID3\x04\x00\x00\x00\x00\x00\x00");
    for field in fields {
        out.extend_from_slice(&field.key.id);
        let frame = out.len();
        // The size, patched in below, and two bytes of flags.
        out.extend([0; 6]);
        out.push(3);
        out.extend(field.key.language.iter().flatten());
        if let Some(description) = &field.description {
            out.extend_from_slice(description.as_bytes());
            out.push(0);
        }
        for (n, value) in field.values.iter().enumerate() {
            if n > 0 {
                out.push(0);
            }
            out.extend_from_slice(value.as_bytes());
        }
        let size = to_syncsafe(out.len() - frame - 6)?;
        out[frame..frame + 4].copy_from_slice(&size);
    }
    let size = to_syncsafe(out.len() - tag - HEADER_LEN)?;
    out[tag + 6..tag + HEADER_LEN].copy_from_slice(&size);
    Ok(())
}

/// Builders of ID3v2 tags and frames for tests.
#[cfg(test)]
pub(crate) mod build {
    use super::to_syncsafe;

    /// An ID3v2 tag of `version` and `flags` around `body`.
    pub(crate) fn tag(version: u8, flags: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![b'I', b'D', b'3', version, 0, flags];
        out.extend(to_syncsafe(body.len()).unwrap());
        out.extend_from_slice(body);
        out
    }

    /// A frame of a `version` tag: its `id`, its size, its `flags` (a v2.2
    /// frame has none), and `data`.
    pub(crate) fn frame(version: u8, id: &[u8], flags: u8, data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        let len = u32::try_from(data.len()).unwrap();
        match version {
            2 => out.extend(&len.to_be_bytes()[1..]),
            3 => out.extend(len.to_be_bytes()),
            _ => out.extend(to_syncsafe(data.len()).unwrap()),
        }
        if version > 2 {
            out.extend([0, flags]);
        }
        out.extend_from_slice(data);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::build::{frame, tag};
    use super::*;

    fn read_tag(tag: &[u8]) -> Untagged {
        let mut untagged = Untagged::new(true);
        read(tag, &mut untagged);
        untagged
    }

    /// Each field's name, description, and values.
    fn fields(untagged: &Untagged) -> Vec<(String, Option<&str>, Vec<&str>)> {
        (untagged.fields.iter())
            .map(|field| {
                let values = field.values.iter().map(String::as_str).collect();
                let description = field.description.as_deref();
                (field.key.name().into_owned(), description, values)
            })
            .collect()
    }

    /// The field `id` reading `values`, with `description`.
    fn tag_field(id: &[u8; 4], description: Option<&str>, values: &[&str]) -> TagField {
        TagField {
            key: TagKey::new(Block::Id3, *id),
            description: description.map(str::to_owned),
            values: values.iter().map(|&value| value.to_owned()).collect(),
            latin1: false,
        }
    }

    #[test]
    fn reads_the_text_frames_of_a_v2_3_tag() {
        let mut body = frame(3, b"TPE1", 0, b"\x00Jane Roe\x00");
        // UTF-16 with a little-endian byte-order mark.
        body.extend(frame(3, b"TIT2", 0, b"\x01\xFF\xFEH\x00i\x00"));
        body.extend(frame(3, b"COMM", 0, b"\x00engshort\x00Call me"));
        body.extend(frame(3, b"TXXX", 0, b"\x00Mood\x00calm"));
        body.extend(frame(3, b"APIC", 0, b"\x00image/png\x00\x03\x00\x89PNG"));
        body.extend([0; 16]);
        let untagged = read_tag(&tag(3, 0, &body));
        assert_eq!(
            fields(&untagged),
            [
                ("TPE1".to_owned(), None, vec!["Jane Roe"]),
                ("TIT2".to_owned(), None, vec!["Hi"]),
                ("COMM".to_owned(), Some("short"), vec!["Call me"]),
                ("TXXX".to_owned(), Some("Mood"), vec!["calm"]),
            ]
        );
        assert_eq!(untagged.fields[2].key.language, Some(*b"eng"));
        assert_eq!((untagged.unread, untagged.padding), (1, 0));
    }

    #[test]
    fn reads_the_text_frames_of_a_v2_4_tag() {
        let mut body = frame(4, b"TPE1", 0, b"\x03Jane\x00\x00John\x00");
        body.extend(frame(4, b"TIT2", 0, b"\x02\x00H\x00i"));
        // Unsynchronised, behind a data length indicator: 0xFF 0x00 reads 0xFF.
        body.extend(frame(4, b"TALB", 0x03, b"\x00\x00\x00\x03\x00A\xFF\x00"));
        let untagged = read_tag(&tag(4, 0, &body));
        assert_eq!(
            fields(&untagged),
            [
                ("TPE1".to_owned(), None, vec!["Jane", "John"]),
                ("TIT2".to_owned(), None, vec!["Hi"]),
                ("TALB".to_owned(), None, vec!["A\u{FF}"]),
            ]
        );
    }

    #[test]
    fn a_v2_3_tag_unsynchronised_as_a_whole_is_read() {
        let body = frame(3, b"TPE1", 0, b"\x00Jane\xFF");
        let mut unsynced = Vec::new();
        for b in body {
            unsynced.push(b);
            if b == 0xFF {
                unsynced.push(0);
            }
        }
        let untagged = read_tag(&tag(3, 0x80, &unsynced));
        assert_eq!(untagged.fields[0].values, ["Jane\u{FF}"]);
    }

    #[test]
    fn a_frame_that_cannot_be_read_in_place_is_counted() {
        let mut body = frame(3, b"TPE1", 0x80, b"compressed");
        body.extend(frame(3, b"TPE2", 0, b"\x00"));
        body.extend(frame(3, b"TIT2", 0, b"\x03\xFF"));
        let untagged = read_tag(&tag(3, 0, &body));
        assert!(untagged.fields.is_empty());
        assert_eq!(untagged.unread, 3);
    }

    #[test]
    fn frames_are_counted_not_read_when_fields_are_not() {
        let mut body = frame(3, b"TPE1", 0, b"\x00Jane");
        body.extend(frame(3, b"TYER", 0, b"\x002020"));
        body.extend(frame(3, b"TDAT", 0, b"\x000405"));
        let mut untagged = Untagged::new(false);
        read(&tag(3, 0, &body), &mut untagged);
        assert!(untagged.fields.is_empty());
        assert_eq!(untagged.unread, 3);
    }

    #[test]
    fn stale_bytes_in_the_padding_are_padding() {
        let mut body = frame(3, b"TPE1", 0, b"\x00Jane");
        body.extend(b"\x00\x00old artist");
        let untagged = read_tag(&tag(3, 0, &body));
        assert_eq!((untagged.fields.len(), untagged.padding), (1, 1));
    }

    #[test]
    fn a_frame_past_the_tag_ends_the_read() {
        let mut body = frame(3, b"TPE1", 0, b"\x00Jane");
        body.extend(b"TIT2\x00\x00\x01\x00\x00\x00short");
        let untagged = read_tag(&tag(3, 0, &body));
        assert_eq!((untagged.fields.len(), untagged.unread), (1, 1));
    }

    #[test]
    fn reads_the_text_frames_of_a_v2_2_tag() {
        let mut body = frame(2, b"TT2", 0, b"\x00Song");
        body.extend(frame(2, b"TXX", 0, b"\x00Mood\x00calm"));
        body.extend(frame(2, b"ULT", 0, b"\x00\x01\x02\x03\x00la la"));
        body.extend(frame(2, b"PIC", 0, b"\x00PNG"));
        body.extend([0; 4]);
        let untagged = read_tag(&tag(2, 0, &body));
        assert_eq!(
            fields(&untagged),
            [
                ("TIT2".to_owned(), None, vec!["Song"]),
                ("TXXX".to_owned(), Some("Mood"), vec!["calm"]),
                ("USLT".to_owned(), Some(""), vec!["la la"]),
            ]
        );
        // A language that is no code is written back as unknown.
        assert_eq!(untagged.fields[2].key.language, Some(*b"XXX"));
        assert_eq!((untagged.unread, untagged.padding), (1, 0));
    }

    #[test]
    fn a_compressed_v2_2_tag_is_counted_whole() {
        let untagged = read_tag(&tag(2, 0x40, b"TT2\x00\x00\x05\x00Song"));
        assert!(untagged.fields.is_empty());
        assert_eq!(untagged.unread, 1);
    }

    #[test]
    fn a_frame_with_only_a_description_is_a_field() {
        let body = frame(4, b"TXXX", 0, b"\x03Mood\x00");
        let untagged = read_tag(&tag(4, 0, &body));
        assert_eq!(untagged.fields, [tag_field(b"TXXX", Some("Mood"), &[])]);
    }

    /// The fields a v2.3 tag of the text frames `frames` reads as, and how
    /// many frames it counts.
    fn read_v2_3(frames: &[(&[u8; 4], &str)]) -> (Vec<TagField>, usize) {
        let body: Vec<u8> = (frames.iter())
            .flat_map(|(id, value)| frame(3, *id, 0, format!("\x00{value}").as_bytes()))
            .collect();
        let untagged = read_tag(&tag(3, 0, &body));
        (untagged.fields, untagged.unread)
    }

    #[test]
    fn v2_3_dates_are_read_as_v2_4_timestamps() {
        let (fields, unread) = read_v2_3(&[
            (b"TPE1", "Jane"),
            (b"TIME", "1030"),
            (b"TYER", "2020"),
            (b"TDAT", "0405"),
            (b"TRDA", "June 2020"),
            (b"TORY", "1999"),
            (b"TYER", "2021"),
            (b"TSIZ", "123"),
        ]);
        assert_eq!(
            fields,
            [
                tag_field(b"TPE1", None, &["Jane"]),
                tag_field(b"TDRC", None, &["2020-05-04T10:30"]),
                tag_field(b"TDOR", None, &["1999"]),
            ]
        );
        // The recording dates, the second year, and the size are dropped.
        assert_eq!(unread, 3);
        // A year that is no year is kept as it reads, its date dropped;
        // recording dates stand in when there is no year.
        let (fields, unread) = read_v2_3(&[(b"TYER", "[DATE]"), (b"TDAT", "0405")]);
        assert_eq!(
            (fields, unread),
            (vec![tag_field(b"TDRC", None, &["[DATE]"])], 1)
        );
        let (fields, _) = read_v2_3(&[(b"TRDA", "June 2020")]);
        assert_eq!(fields, [tag_field(b"TDRC", None, &["June 2020"])]);
        let (fields, unread) = read_v2_3(&[(b"TYER", "2020"), (b"TDRC", "2021")]);
        assert_eq!(
            (fields, unread),
            (vec![tag_field(b"TDRC", None, &["2021"])], 1)
        );
    }

    #[test]
    fn a_later_tag_replaces_the_frames_it_carries_again() {
        let mut first = frame(3, b"TIT2", 0, b"\x00Old");
        first.extend(frame(3, b"TPE1", 0, b"\x00Jane"));
        first.extend(frame(3, b"TXXX", 0, b"\x00Mood\x00calm"));
        first.extend(frame(3, b"TXXX", 0, b"\x00Key\x00C"));
        let mut second = frame(4, b"TIT2", 0, b"\x03New");
        second.extend(frame(4, b"TXXX", 0, b"\x03Mood\x00loud"));
        let mut untagged = read_tag(&tag(3, 0, &first));
        read(&tag(4, 0, &second), &mut untagged);
        assert_eq!(
            fields(&untagged),
            [
                ("TPE1".to_owned(), None, vec!["Jane"]),
                ("TXXX".to_owned(), Some("Key"), vec!["C"]),
                ("TIT2".to_owned(), None, vec!["New"]),
                ("TXXX".to_owned(), Some("Mood"), vec!["loud"]),
            ]
        );
        // The two frames replaced are dropped.
        assert_eq!(untagged.unread, 2);
    }

    #[test]
    fn involved_people_are_read_as_v2_4s() {
        let pairs = b"\x00producer\x00Jane\x00mixer\x00John\x00";
        let expected = [tag_field(
            b"TIPL",
            None,
            &["producer", "Jane", "mixer", "John"],
        )];
        let v2_3 = read_tag(&tag(3, 0, &frame(3, b"IPLS", 0, pairs)));
        assert_eq!(v2_3.fields, expected);
        let v2_2 = read_tag(&tag(2, 0, &frame(2, b"IPL", 0, pairs)));
        assert_eq!(v2_2.fields, expected);
        let v2_4 = read_tag(&tag(4, 0, &frame(4, b"TIPL", 0, pairs)));
        assert_eq!(v2_4.fields, expected);
    }

    #[test]
    fn a_v2_3_list_of_people_is_split_at_its_slashes() {
        let (fields, _) = read_v2_3(&[(b"TPE1", "Jane/John"), (b"TRCK", "4/9")]);
        assert_eq!(
            fields,
            [
                tag_field(b"TPE1", None, &["Jane", "John"]),
                tag_field(b"TRCK", None, &["4/9"]),
            ]
        );
        let v2_2 = read_tag(&tag(2, 0, &frame(2, b"TCM", 0, b"\x00Jane/John")));
        assert_eq!(v2_2.fields, [tag_field(b"TCOM", None, &["Jane", "John"])]);
        // v2.4 separates a list with NULs, so a slash is text.
        let v2_4 = read_tag(&tag(4, 0, &frame(4, b"TPE1", 0, b"\x03AC/DC")));
        assert_eq!(v2_4.fields, [tag_field(b"TPE1", None, &["AC/DC"])]);
    }

    #[test]
    fn written_fields_read_back() {
        let fields = [
            tag_field(b"TPE1", None, &["Jöhn", "Jane"]),
            TagField {
                key: TagKey {
                    language: Some(*b"eng"),
                    ..TagKey::new(Block::Id3, *b"COMM")
                },
                ..tag_field(b"COMM", Some("note"), &["hello"])
            },
            tag_field(b"TXXX", Some(""), &["x"]),
        ];
        let mut out = Vec::new();
        write(&fields, &mut out).unwrap();
        let untagged = read_tag(&out);
        assert_eq!(untagged.fields, fields);
        assert_eq!((untagged.unread, untagged.padding), (0, 0));
    }

    #[test]
    fn a_tag_past_16_kib_is_sized_in_seven_bit_bytes() {
        let value = "a".repeat(20_000);
        let fields = [tag_field(b"TIT2", None, &[&value])];
        let mut out = Vec::new();
        write(&fields, &mut out).unwrap();
        assert_eq!(tag_len(&out), Some(out.len()));
        assert_eq!(read_tag(&out).fields, fields);
        let built = tag(
            3,
            0,
            &frame(3, b"TIT2", 0, format!("\x00{value}").as_bytes()),
        );
        assert_eq!(read_tag(&built).fields, fields);
    }
}
