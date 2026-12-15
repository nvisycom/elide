//! MP3 tags: the ID3v2, ID3v1, APEv2, Lyrics3, and LAME tags an MP3 carries.
//!
//! The ID3v2 tags at either end of the frame stream are read field by field,
//! and the ID3v1, APEv2, and Lyrics3 blocks at its end are counted whole; the
//! encoder version a LAME tag records in the first frame is blanked.

use std::ops::Range;
use std::str;

use bytes::Bytes;
use elide_core::{Error, Result};
use symphonia::core::checksum::Crc16AnsiLe;
use symphonia::core::io::Monitor;

use super::{Untagged, be, id3, le};

/// What the MP3 `bytes` carry beside their frame stream, read into `into`;
/// an error if a tag block's declared size overruns the file.
pub(super) fn untag(bytes: &[u8], mut into: Untagged) -> Result<Untagged> {
    let mut start = 0;
    while let Some(len) = id3::tag_len(&bytes[start..]) {
        let len = within(len, bytes.len() - start, "ID3v2 tag")?;
        id3::read(&bytes[start..start + len], &mut into);
        start += len;
    }
    let blocks = [id3v1_tag, apev2_tag, lyrics3v2_tag, lyrics3v1_tag];
    let mut end = bytes.len();
    loop {
        let tail = &bytes[start..end];
        if let Some(len) = id3v2_footer_tag(tail)? {
            id3::read(&tail[tail.len() - len..], &mut into);
            end -= len;
            continue;
        }
        let block = blocks.iter().find_map(|block| block(tail).transpose());
        let Some(len) = block.transpose()? else {
            break;
        };
        into.unread += 1;
        end -= len;
    }
    into.unread += usize::from(encoder_version(&bytes[start..end]).is_some());
    into.kept.push(start..end);
    Ok(into)
}

/// The `frames` of the MP3 `bytes`, the encoder version of their LAME tag
/// blanked: a slice of `bytes` when there is none to blank.
pub(super) fn body(bytes: Bytes, frames: Range<usize>) -> Bytes {
    if encoder_version(&bytes[frames.clone()]).is_none() {
        return bytes.slice(frames);
    }
    let mut frames = bytes[frames].to_vec();
    blank_encoder_version(&mut frames);
    frames.into()
}

/// The length of a LAME extension, the last two bytes of which are its CRC.
const LAME_EXTENSION_LEN: usize = 36;

/// Blank the encoder version a LAME tag records in an MP3's first frame.
///
/// The Xing/Info frame opening an MP3 is a silent frame that holds what a
/// player needs (the frame count and seek table, the encoder delay and padding
/// for gapless playback) and, in its LAME extension, the encoder's name and
/// version (`LAME3.100`, `Lavc58.91`). Decoders read the delay and padding only
/// when the name is a known encoder, so the four-byte family stays and only the
/// version that fingerprints the tool chain is blanked. The tag's CRC is then
/// recomputed, so a decoder still trusts the rest of the tag.
fn blank_encoder_version(frames: &mut [u8]) {
    let Some(at) = encoder_version(frames) else {
        return;
    };
    frames[at + 4..at + 9].fill(b' ');
    // The CRC covers the frame up to itself; one written as zero is ignored by
    // decoders, so it stays zero.
    let crc_at = at + LAME_EXTENSION_LEN - 2;
    if let Some(stored) = frames.get(crc_at..crc_at + 2)
        && stored != [0, 0]
    {
        let mut crc = Crc16AnsiLe::new(0);
        crc.process_buf_bytes(&frames[..crc_at]);
        frames[crc_at..crc_at + 2].copy_from_slice(&crc.crc().to_be_bytes());
    }
}

/// Where the LAME extension of the Xing/Info tag in the frame opening `frames`
/// starts, when it records an encoder version that is not yet blank.
///
/// The tag follows the frame header and the side information, whose length
/// depends on the MPEG version and channel mode; its flags say which optional
/// fields (frame count, byte count, seek table, quality) precede the extension.
fn encoder_version(frames: &[u8]) -> Option<usize> {
    let header = be(frames.get(..4)?);
    let synced = header >> 21 == 0x7FF;
    let version = (header >> 19) & 0b11;
    let layer_three = (header >> 17) & 0b11 == 0b01;
    if !synced || version == 0b01 || !layer_three {
        return None;
    }
    let mpeg1 = version == 0b11;
    let mono = (header >> 6) & 0b11 == 0b11;
    let side_info = match (mpeg1, mono) {
        (true, true) => 17,
        (true, false) => 32,
        (false, true) => 9,
        (false, false) => 17,
    };
    let tag = 4 + side_info;
    let id = frames.get(tag..tag + 4)?;
    if id != b"Xing" && id != b"Info" {
        return None;
    }
    let flags = be(frames.get(tag + 4..tag + 8)?);
    let optional = [(0x1, 4), (0x2, 4), (0x4, 100), (0x8, 4)]
        .into_iter()
        .filter(|&(flag, _)| flags & flag != 0)
        .map(|(_, len)| len)
        .sum::<usize>();
    let at = tag + 8 + optional;
    // The encoder field must be whole to edit it.
    let version = frames.get(at + 4..at + 9)?;
    version.iter().any(|&b| b != b' ').then_some(at)
}

/// `len` when it fits in `available` bytes, else a malformed error naming
/// `what` overran.
fn within(len: usize, available: usize, what: &str) -> Result<usize> {
    if len > available {
        return Err(Error::malformed(format!("{what} overruns the file")));
    }
    Ok(len)
}

/// The length of the ID3v2 tag closing `bytes` with a `3DI` footer, or `None`.
///
/// The footer is a copy of the tag's header, so it closes a tag only when the
/// header it sizes opens one: an `ID3` header of the same version, flags (the
/// footer's among them), and size. A footer without one is refused rather
/// than read as audio: what it closes is no frame of the stream, and keeping
/// it would carry whatever it holds into the output.
fn id3v2_footer_tag(bytes: &[u8]) -> Result<Option<usize>> {
    let Some(footer) = bytes.len().checked_sub(10).map(|at| &bytes[at..]) else {
        return Ok(None);
    };
    if !footer.starts_with(b"3DI") {
        return Ok(None);
    }
    let len = id3::syncsafe(&footer[6..10])
        .and_then(|len| len.checked_add(20))
        .ok_or_else(|| Error::malformed("ID3v2 footer size is not syncsafe"))?;
    let len = within(len, bytes.len(), "ID3v2 footer tag")?;
    let header = &bytes[bytes.len() - len..][..10];
    if footer[5] & 0x10 == 0 || !header.starts_with(b"ID3") || header[3..] != footer[3..] {
        return Err(Error::malformed("ID3v2 footer does not match its header"));
    }
    Ok(Some(len))
}

/// The length of the ID3v1 tag (with its enhanced `TAG+` block, when present)
/// closing `bytes`, or `None`.
fn id3v1_tag(bytes: &[u8]) -> Result<Option<usize>> {
    let Some(at) = bytes.len().checked_sub(128) else {
        return Ok(None);
    };
    if !bytes[at..].starts_with(b"TAG") {
        return Ok(None);
    }
    let enhanced = at
        .checked_sub(227)
        .is_some_and(|plus| bytes[plus..].starts_with(b"TAG+"));
    Ok(Some(if enhanced { 128 + 227 } else { 128 }))
}

/// The length of the APEv2 tag (footer, items, and optional header) closing
/// `bytes`, or `None`.
fn apev2_tag(bytes: &[u8]) -> Result<Option<usize>> {
    let Some(footer) = bytes.len().checked_sub(32).map(|at| &bytes[at..]) else {
        return Ok(None);
    };
    if !footer.starts_with(b"APETAGEX") {
        return Ok(None);
    }
    // The size covers the items and the footer, so it is never under the
    // footer's own 32 bytes; a smaller one would peel nothing off and loop.
    let size = le(&footer[12..16]);
    if size < 32 {
        return Err(Error::malformed(
            "APEv2 tag size is smaller than its footer",
        ));
    }
    let header = if le(&footer[20..24]) & 0x8000_0000 != 0 {
        32
    } else {
        0
    };
    let len =
        (size.checked_add(header)).ok_or_else(|| Error::malformed("APEv2 tag size overflows"))?;
    within(len, bytes.len(), "APEv2 tag").map(Some)
}

/// The length of the Lyrics3v2 block closing `bytes`, or `None`.
fn lyrics3v2_tag(bytes: &[u8]) -> Result<Option<usize>> {
    const END: &[u8] = b"LYRICS200";
    if !bytes.ends_with(END) || bytes.len() < END.len() + 6 {
        return Ok(None);
    }
    let digits = &bytes[bytes.len() - END.len() - 6..bytes.len() - END.len()];
    let size = str::from_utf8(digits)
        .ok()
        .and_then(|d| d.parse::<usize>().ok())
        .ok_or_else(|| Error::malformed("Lyrics3 block size is not a number"))?;
    let len = within(size + 6 + END.len(), bytes.len(), "Lyrics3 block")?;
    if !bytes[bytes.len() - len..].starts_with(b"LYRICSBEGIN") {
        return Err(Error::malformed(
            "Lyrics3 block does not open with LYRICSBEGIN",
        ));
    }
    Ok(Some(len))
}

/// The length of the Lyrics3 (v1) block closing `bytes`, or `None`: free-text
/// lyrics between `LYRICSBEGIN` and `LYRICSEND`, at most 5100 bytes of them,
/// with no size field, so the start is found by searching back for its marker.
fn lyrics3v1_tag(bytes: &[u8]) -> Result<Option<usize>> {
    const BEGIN: &[u8] = b"LYRICSBEGIN";
    const END: &[u8] = b"LYRICSEND";
    const MAX_LYRICS: usize = 5100;
    if !bytes.ends_with(END) {
        return Ok(None);
    }
    let window = (BEGIN.len() + MAX_LYRICS + END.len()).min(bytes.len());
    let tail = &bytes[bytes.len() - window..];
    let begin = tail.windows(BEGIN.len()).rposition(|w| w == BEGIN);
    Ok(begin.map(|begin| window - begin))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::default::get_probe;

    use super::*;
    use crate::engine::tags::id3::build::{frame, tag};
    use crate::test_util;

    /// What `untag` finds in `bytes`, and their frames once it is removed.
    fn strip(bytes: &[u8]) -> Result<(Untagged, Bytes)> {
        let untagged = untag(bytes, Untagged::new(true))?;
        let frames = untagged.kept[0].clone();
        let frames = body(Bytes::copy_from_slice(bytes), frames);
        Ok((untagged, frames))
    }

    const FRAMES: &[u8] = b"\xFF\xFBframe-data";

    /// The encoder delay and padding the test LAME tag records.
    const DELAY: u32 = 576;
    const PADDING: u32 = 100;

    /// `audio` (a raw LAME stream of 64 kbit/s, 16 kHz mono MPEG-2 frames)
    /// opened by an Info frame whose LAME extension names `LAME3.100` and
    /// records [`DELAY`] and [`PADDING`], with a valid tag CRC.
    fn with_lame_tag(audio: &[u8]) -> Vec<u8> {
        // The audio's own header, padding bit cleared: 72 * 64000 / 16000.
        let mut frame = audio[..4].to_vec();
        frame[2] &= !0b10;
        frame.resize(4 + 9, 0);
        frame.extend_from_slice(b"Info");
        frame.extend(0u32.to_be_bytes());
        let extension = frame.len();
        frame.extend_from_slice(b"LAME3.100");
        // Revision, lowpass, peak, two gains, flags, and bitrate.
        frame.extend([0; 12]);
        let trim = ((DELAY - 529) << 12) | (PADDING + 529);
        frame.extend(&trim.to_be_bytes()[1..]);
        frame.extend([0; 10]);
        let crc_at = extension + LAME_EXTENSION_LEN - 2;
        let mut crc = Crc16AnsiLe::new(0);
        crc.process_buf_bytes(&frame[..crc_at]);
        frame.extend(crc.crc().to_be_bytes());
        frame.resize(288, 0);
        frame.extend_from_slice(audio);
        frame
    }

    /// The encoder delay and padding a decoder reads from `bytes`.
    fn gapless(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
        let source = Cursor::new(bytes.to_vec());
        let mss = MediaSourceStream::new(Box::new(source), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("mp3");
        let reader = get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .expect("probe");
        let track = reader.default_track(TrackType::Audio).expect("track");
        (track.delay, track.padding)
    }

    #[test]
    fn the_encoder_version_is_blanked_and_gapless_playback_kept() {
        let bytes = with_lame_tag(&test_util::mp3_tone(1));
        assert_eq!(gapless(&bytes), (Some(DELAY), Some(PADDING)));

        let (untagged, frames) = strip(&bytes).unwrap();
        assert_eq!(untagged.unread, 1);
        assert!(contains(&frames, b"LAME     "));
        // The recomputed CRC still verifies, so the decoder keeps the trim.
        assert_eq!(gapless(&frames), (Some(DELAY), Some(PADDING)));
        // Only the version changed.
        let changed = bytes.iter().zip(&frames).filter(|(a, b)| a != b).count();
        assert!(changed <= 5 + 2, "{changed} bytes changed");

        // A blanked tag has nothing left to strip.
        assert_eq!(strip(&frames).unwrap().0.unread, 0);
    }

    #[test]
    fn a_stream_without_a_lame_tag_is_unchanged() {
        let tone = test_util::mp3_tone(1);
        let (untagged, frames) = strip(&tone).unwrap();
        assert_eq!((untagged.unread, frames), (0, tone));
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    /// An ID3v1 tag naming `artist`.
    fn id3v1(artist: &str) -> Vec<u8> {
        let mut out = b"TAG".to_vec();
        out.resize(33, 0);
        out.extend_from_slice(artist.as_bytes());
        out.resize(128, 0);
        out
    }

    /// An APEv2 tag with a header, around `items`.
    fn apev2(items: &[u8]) -> Vec<u8> {
        let block = |flags: u32| {
            let mut b = b"APETAGEX".to_vec();
            b.extend(2000u32.to_le_bytes());
            b.extend(((items.len() + 32) as u32).to_le_bytes());
            b.extend(1u32.to_le_bytes());
            b.extend(flags.to_le_bytes());
            b.extend([0; 8]);
            b
        };
        let mut out = block(0xA000_0000);
        out.extend_from_slice(items);
        out.extend(block(0x8000_0000));
        out
    }

    #[test]
    fn strips_every_tag_block_from_both_ends() {
        let mut bytes = tag(3, 0, b"TPE1 Jane Roe");
        bytes.extend(tag(3, 0, b"APIC cover"));
        bytes.extend_from_slice(FRAMES);
        bytes.extend(apev2(b"Artist=Jane"));
        bytes.extend(id3v1("Jane"));
        let (untagged, frames) = strip(&bytes).unwrap();
        assert_eq!((untagged.unread, &frames[..]), (4, FRAMES));
    }

    #[test]
    fn strips_an_id3v2_tag_closed_by_a_footer() {
        let tagged = tag(4, 0x10, &frame(4, b"TPE1", 0, b"\x03Jane"));
        let mut footer = tagged[..10].to_vec();
        footer[..3].copy_from_slice(b"3DI");
        let mut bytes = FRAMES.to_vec();
        bytes.extend(&tagged);
        bytes.extend(&footer);
        let (untagged, frames) = strip(&bytes).unwrap();
        assert_eq!((untagged.fields.len(), &frames[..]), (1, FRAMES));
    }

    /// A footer no header of its own opens is refused, not cut from the audio
    /// nor kept in it.
    #[test]
    fn a_footer_without_its_header_is_refused() {
        let mut bytes = FRAMES.to_vec();
        bytes.extend(b"3DI\x04\x00\x10\x00\x00\x00\x01");
        assert!(strip(&bytes).is_err());
        // As is one whose size runs past the file.
        let mut bytes = FRAMES.to_vec();
        bytes.extend(b"3DI\x04\x00\x10\x7F\x7F\x7F\x7F");
        assert!(strip(&bytes).is_err());
    }

    #[test]
    fn strips_a_lyrics3_v1_block() {
        let mut bytes = FRAMES.to_vec();
        bytes.extend_from_slice(b"LYRICSBEGINJane Roe, verse oneLYRICSEND");
        bytes.extend(id3v1("Jane"));
        let (untagged, frames) = strip(&bytes).unwrap();
        assert_eq!((untagged.unread, &frames[..]), (2, FRAMES));
    }

    /// An APEv2 footer claiming a size under its own 32 bytes would peel
    /// nothing off; it is refused rather than looped on.
    #[test]
    fn rejects_an_apev2_tag_smaller_than_its_footer() {
        let mut bytes = FRAMES.to_vec();
        let mut footer = b"APETAGEX".to_vec();
        footer.extend(2000u32.to_le_bytes());
        footer.extend(0u32.to_le_bytes());
        footer.extend(0u32.to_le_bytes());
        footer.extend(0u32.to_le_bytes());
        footer.extend([0; 8]);
        bytes.extend(footer);
        assert!(strip(&bytes).is_err());
    }

    #[test]
    fn strips_a_lyrics3_block() {
        let mut bytes = FRAMES.to_vec();
        let lyrics = b"LYRICSBEGININD00002Jane";
        bytes.extend_from_slice(lyrics);
        bytes.extend(format!("{:06}LYRICS200", lyrics.len()).as_bytes());
        assert_eq!(strip(&bytes).unwrap().1, FRAMES);
    }

    #[test]
    fn leaves_an_untagged_stream_unchanged() {
        let (untagged, frames) = strip(FRAMES).unwrap();
        assert_eq!((&frames[..], untagged.unread), (FRAMES, 0));
    }

    #[test]
    fn rejects_a_tag_that_overruns_the_file() {
        let mut bytes = b"ID3\x03\x00\x00\x00\x00\x7F\x7F".to_vec();
        bytes.extend_from_slice(FRAMES);
        assert!(strip(&bytes).is_err());
    }
}
