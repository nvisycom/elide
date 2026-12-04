//! JSON string-escape helpers, independent of the slot/leaf model.
//!
//! [`decode_escape`] reads one `\`-escape and reports its source-byte span
//! plus the character it denotes, the source↔value offset mapping and the
//! lexer both walk escapes through it. [`json_escape`] is the inverse used
//! when splicing a redaction back into a quoted value.

use std::fmt::Write as _;

use elide_codec::content::Charset;

/// Escape a string so it is safe to splice inside a JSON string value in
/// `charset`: `\` and `"` take their two-char escapes, every C0 control
/// character (`U+0000..=U+001F`), which is illegal raw inside a JSON string,
/// takes its short escape (`\n`, `\t`, …) or `\uXXXX`, and so does every
/// character `charset` lacks. Used when a redaction replacement is spliced
/// back into a quoted value.
pub(super) fn json_escape(s: &str, charset: &Charset) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // A C0 control, or a character the charset lacks (in UTF-16 code
            // units, a surrogate pair past the BMP), as `\uXXXX`.
            c if u32::from(c) < 0x20 || !charset.has(c) => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// One JSON string escape: how many source bytes it spans, and the character
/// it denotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Escape {
    /// The bytes it spans in the source, its `\` included.
    pub(super) len: usize,
    /// The character it denotes.
    pub(super) character: char,
}

impl Escape {
    /// An escape of `len` source bytes denoting `character`.
    const fn new(len: usize, character: char) -> Self {
        Self { len, character }
    }
}

/// Decode the JSON string escape beginning at `bytes[0]` (which must be `\`).
///
/// A simple escape (`\"`, `\\`, `\/`, `\n`, `\r`, `\t`, `\b`, `\f`) is 2 source
/// bytes; a `\uXXXX` BMP escape is 6; a `𐀀` surrogate pair is 12.
/// `None` for a malformed or unterminated escape (bad hex, a lone or
/// mismatched surrogate). The decoded `char`'s [`char::len_utf8`] is how many
/// value bytes the escape contributes, the two lengths differ, which is why
/// the source↔value offset mapping walks escapes through this helper.
pub(super) fn decode_escape(bytes: &[u8]) -> Option<Escape> {
    let simple = |character| Some(Escape::new(2, character));
    match bytes.get(1)? {
        b'"' => simple('"'),
        b'\\' => simple('\\'),
        b'/' => simple('/'),
        b'n' => simple('\n'),
        b'r' => simple('\r'),
        b't' => simple('\t'),
        b'b' => simple('\u{0008}'),
        b'f' => simple('\u{000c}'),
        b'u' => {
            let hi = hex4(bytes.get(2..6)?)?;
            // A high surrogate must be followed by `\uXXXX` low surrogate; the
            // pair decodes to one supplementary-plane codepoint.
            if (0xD800..=0xDBFF).contains(&hi) {
                if bytes.get(6..8) != Some(b"\\u") {
                    return None;
                }
                let lo = hex4(bytes.get(8..12)?)?;
                if !(0xDC00..=0xDFFF).contains(&lo) {
                    return None;
                }
                let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                return char::from_u32(cp).map(|c| Escape::new(12, c));
            }
            // A lone low surrogate is invalid; any other value is a BMP char.
            if (0xDC00..=0xDFFF).contains(&hi) {
                return None;
            }
            char::from_u32(hi).map(|c| Escape::new(6, c))
        }
        _ => None,
    }
}

/// Parse exactly four ASCII hex digits into a `u32`.
fn hex4(bytes: &[u8]) -> Option<u32> {
    if bytes.len() != 4 {
        return None;
    }
    let mut value = 0u32;
    for &b in bytes {
        value = value * 16 + (b as char).to_digit(16)?;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use elide_codec::content::ContentData;

    use super::*;

    #[test]
    fn decode_escape_handles_simple_bmp_and_surrogate_pairs() {
        assert_eq!(decode_escape(b"\\n"), Some(Escape::new(2, '\n')));
        assert_eq!(decode_escape(b"\\u00e9"), Some(Escape::new(6, '\u{e9}')));
        assert_eq!(
            decode_escape(b"\\uD83D\\uDE00"),
            Some(Escape::new(12, '\u{1F600}'))
        );
        // Malformed: bad hex, a lone high surrogate, a lone low surrogate.
        assert_eq!(decode_escape(b"\\u00zz"), None);
        assert_eq!(decode_escape(b"\\uD83D"), None);
        assert_eq!(decode_escape(b"\\uDE00"), None);
    }

    #[test]
    fn json_escape_covers_quotes_backslash_and_control_chars() {
        let utf8 = Charset::utf8();
        assert_eq!(json_escape("a\\b\"c", utf8), "a\\\\b\\\"c");
        // Short escapes for the common controls…
        assert_eq!(json_escape("x\ny\tz", utf8), "x\\ny\\tz");
        // …and `\uXXXX` for other C0 controls, which are illegal raw in a
        // JSON string (a NUL or a bell must not be spliced in unescaped).
        assert_eq!(json_escape("\u{0}\u{7}", utf8), "\\u0000\\u0007");
        // A plain string is unchanged.
        assert_eq!(json_escape("hello", utf8), "hello");
    }

    #[test]
    fn json_escape_covers_what_the_charset_lacks() {
        let content =
            ContentData::from_text("x").with_content_type("application/json; charset=shift_jis");
        let (_, shift_jis) = Charset::read(&content, None).unwrap();
        // Shift_JIS writes `¥` as the byte that reads `\`.
        assert_eq!(json_escape("日¥😀", &shift_jis), "日\\u00a5\\ud83d\\ude00");
    }
}
