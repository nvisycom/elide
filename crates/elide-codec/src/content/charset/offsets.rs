//! Where the text a [`Charset`] read lies in the bytes it was read from.

use std::ops::Range;

use encoding_rs::{Encoding, UTF_8};

use super::Charset;
use crate::extract::{OffsetMap, OffsetRun, RunKind};

impl Charset {
    /// Where the text [`read`] from `bytes` lies in them: each
    /// stretch of the text mapped onto the bytes it was read from, past the
    /// byte-order mark.
    ///
    /// ASCII a single byte reads as is mapped one-for-one; every other
    /// character maps atomically onto all the bytes it was read from, an
    /// escape sequence switching its run (ISO-2022-JP) included.
    ///
    /// [`read`]: Self::read
    #[must_use]
    pub fn offsets(&self, bytes: &[u8]) -> OffsetMap {
        let base = if self.bom {
            Encoding::for_bom(bytes).map_or(0, |(_, len)| len)
        } else {
            0
        };
        let body = &bytes[base..];
        let mut runs: Vec<OffsetRun> = Vec::new();
        if self.encoding == UTF_8 {
            // Read as it stands: each character is its own bytes.
            let text = str::from_utf8(body).unwrap_or_default();
            for (at, c) in text.char_indices() {
                let len = c.len_utf8();
                push_run(&mut runs, at..at + len, base + at..base + at + len);
            }
            return OffsetMap::new(runs);
        }
        let mut decoder = self.encoding.new_decoder_without_bom_handling();
        let (mut text, mut from) = (0, base);
        let mut out = [0; 16];
        for (at, &byte) in body.iter().enumerate() {
            let last = at + 1 == body.len();
            let (_, _, written) =
                decoder.decode_to_utf8_without_replacement(&[byte], &mut out, last);
            if written == 0 {
                continue;
            }
            let to = base + at + 1;
            push_run(&mut runs, text..text + written, from..to);
            (text, from) = (text + written, to);
        }
        OffsetMap::new(runs)
    }
}

/// Add to `runs` that the text `decoded` was read from the bytes `raw`: an
/// ASCII byte read as itself one-for-one, joined to the stretch before it,
/// and any other character atomically.
fn push_run(runs: &mut Vec<OffsetRun>, decoded: Range<usize>, raw: Range<usize>) {
    let single = decoded.len() == 1 && raw.len() == 1;
    match runs.last_mut() {
        Some(run) if single && run.kind == RunKind::Identity => {
            run.decoded.end = decoded.end;
            run.raw.end = raw.end;
        }
        _ if single => runs.push(OffsetRun::identity(decoded, raw)),
        _ => runs.push(OffsetRun::entity(decoded, raw)),
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;
    use crate::content::ContentData;

    fn read(bytes: &'static [u8], content_type: Option<&'static str>) -> (String, Charset) {
        let mut content = ContentData::new(Bytes::from_static(bytes));
        if let Some(content_type) = content_type {
            content = content.with_content_type(content_type);
        }
        Charset::read(&content, None).unwrap()
    }

    /// Where `needle` of the text read from `bytes` lies in them.
    fn raw_of(
        bytes: &'static [u8],
        content_type: Option<&'static str>,
        needle: &str,
    ) -> Range<usize> {
        let (text, charset) = read(bytes, content_type);
        let at = text.find(needle).unwrap();
        let [range] =
            <[_; 1]>::try_from(charset.offsets(bytes).raw_ranges(at..at + needle.len())).unwrap();
        range
    }

    #[test]
    fn the_text_maps_onto_the_bytes_it_was_read_from() {
        // Each `é` is one byte read as two.
        let latin = b"caf\xE9 jos\xE9@x.org";
        let latin1 = Some("text/plain; charset=iso-8859-1");
        assert_eq!(raw_of(latin, latin1, "jos\u{e9}@x.org"), 5..15);
        assert_eq!(raw_of(latin, latin1, "\u{e9}"), 3..4);
        // Each character two bytes, after a two-byte mark.
        let utf16 = b"\xFF\xFEa\0b\0c\0";
        assert_eq!(raw_of(utf16, None, "bc"), 4..8);
        // A surrogate pair is one character.
        let pair = b"\xFF\xFE=\xD8\0\xDEa\0";
        assert_eq!(raw_of(pair, None, "a"), 6..8);
        // In UTF-8 too a character is its bytes whole, and part of them is
        // no character.
        let utf8 = "caf\u{e9} x".as_bytes();
        assert_eq!(raw_of(utf8, None, "\u{e9}"), 3..5);
        let (_, charset) = read(utf8, None);
        assert_eq!(charset.offsets(utf8).whole(3..5), Some(3..5));
        assert_eq!(charset.offsets(utf8).whole(4..5), None);
        // A UTF-8 mark is passed over.
        assert_eq!(raw_of(b"\xEF\xBB\xBFab", None, "b"), 4..5);
        // Shift_JIS: two bytes a character.
        let sjis = b"\x93\x8C\x8B\x9E x";
        assert_eq!(
            raw_of(sjis, Some("text/plain; charset=shift_jis"), "x"),
            5..6
        );
        assert_eq!(
            raw_of(sjis, Some("text/plain; charset=shift_jis"), "\u{4eac}"),
            2..4
        );
    }

    #[test]
    fn an_escape_sequence_maps_with_the_character_after_it() {
        // `ESC $ B` switches to JIS X 0208, `ESC ( B` back to ASCII.
        let jis = b"a\x1b$B5~\x1b(Bb";
        let content_type = Some("text/plain; charset=iso-2022-jp");
        assert_eq!(raw_of(jis, content_type, "\u{4eac}"), 1..6);
        assert_eq!(raw_of(jis, content_type, "b"), 6..10);
    }
}
