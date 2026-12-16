//! Character references: [`decode_references`] reads them.
//!
//! [`joined_close`] only locates: it finds the `>` that would close a `]]>`
//! where a cut joins two texts, which the caller then writes as `&gt;`.
//!
//! References are decoded by XML's or HTML's rules, with the [`OffsetMap`] back
//! to the text's raw bytes.
//!
//! A text a reader sees has its references resolved (`&amp;` reads as `&`,
//! `&#64;` as `@`), so detection reads the decoded text and a redaction maps
//! back through the offset map onto the raw spelling. The decoder needs no
//! parser, so a format that reads XML another way (an OOXML part) decodes its
//! text here too.

use std::ops::Range;

use elide_codec::extract::{OffsetMap, OffsetRun};
#[cfg(feature = "html")]
use html5ever::data::NAMED_ENTITIES;

/// The rules a [`decode_references`] reads character references by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacterReferences {
    /// XML: its five predefined names and numeric references, each ending in
    /// `;`.
    ///
    /// The names are `amp`, `lt`, `gt`, `quot`, and `apos`.
    Xml,
    /// HTML: the WHATWG table of names the HTML parser reads by.
    ///
    /// Without the `html` feature, the names are XML's five. A numeric
    /// reference may omit its `;`, and reads a C1 control code as its
    /// Windows-1252 character and a null, a surrogate, or a code past Unicode
    /// as U+FFFD, as a browser reads them. A legacy name written without its
    /// `;` (`&amp`, `&copy`), which a browser also decodes, stays as written:
    /// none decodes to a character a script scheme is spelled with, so only the
    /// text detection reads differs.
    Html,
}

impl CharacterReferences {
    /// The text the reference at the start of `rest` (just past its `&`) stands
    /// for, and how many bytes of `rest` it spans.
    fn decode(self, rest: &str) -> Option<(Decoded, usize)> {
        if let Some(number) = rest.strip_prefix('#') {
            let (digits, radix, prefix) = match number.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16, 2),
                None => (number, 10, 1),
            };
            let len = digits
                .find(|c: char| !c.is_digit(radix))
                .unwrap_or(digits.len());
            if len == 0 {
                return None;
            }
            // A code too long for `u32` is past Unicode either way.
            let code = u32::from_str_radix(&digits[..len], radix).unwrap_or(u32::MAX);
            let semicolon = digits[len..].starts_with(';');
            let character = match self {
                Self::Xml if !semicolon => return None,
                Self::Xml => char::from_u32(code).filter(|c| *c != '\0')?,
                Self::Html => html_numeric(code),
            };
            return Some((character.into(), prefix + len + usize::from(semicolon)));
        }
        // A name is never longer than the longest HTML5 one, so the search for
        // its `;` stops there rather than scanning the rest of the text.
        let semicolon = rest
            .bytes()
            .take(LONGEST_NAME + 1)
            .position(|byte| byte == b';')?;
        let decoded = self.named(&rest[..=semicolon])?;
        Some((decoded, semicolon + 1))
    }

    /// The text the named reference `name`, with its `;`, stands for.
    fn named(self, name: &str) -> Option<Decoded> {
        match self {
            Self::Xml => predefined(name).map(Decoded::from),
            #[cfg(feature = "html")]
            Self::Html => {
                // The table holds each prefix of a name too, standing for no
                // character, and the legacy names without their `;`, which
                // `name` never is.
                let &(first, second) = NAMED_ENTITIES.get(name).filter(|(first, _)| *first != 0)?;
                let second = match second {
                    0 => None,
                    code => Some(char::from_u32(code)?),
                };
                Some(Decoded(char::from_u32(first)?, second))
            }
            #[cfg(not(feature = "html"))]
            Self::Html => predefined(name).map(Decoded::from),
        }
    }
}

/// The character XML's predefined reference `name`, with its `;`, stands for.
fn predefined(name: &str) -> Option<char> {
    Some(match name {
        "amp;" => '&',
        "lt;" => '<',
        "gt;" => '>',
        "quot;" => '"',
        "apos;" => '\'',
        _ => return None,
    })
}

/// The text a character reference or a percent-encoded character reads as:
/// one character, or two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Decoded(char, Option<char>);

impl Decoded {
    /// Its characters, in order.
    pub(crate) fn chars(self) -> impl Iterator<Item = char> {
        std::iter::once(self.0).chain(self.1)
    }
}

impl From<char> for Decoded {
    fn from(c: char) -> Self {
        Self(c, None)
    }
}

/// Text read from its escaped spelling, mapped back to the source bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedText {
    /// The text as read.
    pub text: String,
    /// The map from [`text`] back to the source bytes.
    ///
    /// [`text`]: Self::text
    pub offsets: OffsetMap,
}

/// A stretch of escaped text read as other text: a character reference, or a
/// percent-encoded character.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    /// The range of the escaped text it spans.
    pub(crate) range: Range<usize>,
    /// The text it reads as.
    pub(crate) text: Decoded,
}

/// Decode the escaped text `raw`, with the map back to its source bytes.
///
/// `raw`'s first byte sits at `base` in its source; the map translates decoded
/// offsets back to the source.
///
/// Character references decode by `rules`. A reference that does not decode (an
/// unknown name, a code that is no character, a `&` that starts no reference)
/// stays as written, as text.
pub fn decode_references(raw: &str, base: usize, rules: CharacterReferences) -> DecodedText {
    decode_tokens(raw, base, references(raw, rules))
}

/// `raw` with each of its `tokens`, in order, read as its text, with the map
/// back to its source bytes, each token an atomic run.
///
/// `raw`'s first byte sits at `base` in its source.
pub(crate) fn decode_tokens(
    raw: &str,
    base: usize,
    tokens: impl IntoIterator<Item = Token>,
) -> DecodedText {
    let mut decoded = String::with_capacity(raw.len());
    let mut runs = Vec::new();
    // `copied` is the raw offset past the last token.
    let mut copied = 0;
    for Token { range: token, text } in tokens {
        if copied < token.start {
            let start = decoded.len();
            decoded.push_str(&raw[copied..token.start]);
            runs.push(OffsetRun::identity(
                start..decoded.len(),
                base + copied..base + token.start,
            ));
        }
        let start = decoded.len();
        decoded.extend(text.chars());
        runs.push(OffsetRun::entity(
            start..decoded.len(),
            base + token.start..base + token.end,
        ));
        copied = token.end;
    }
    if copied < raw.len() {
        let start = decoded.len();
        decoded.push_str(&raw[copied..]);
        runs.push(OffsetRun::identity(
            start..decoded.len(),
            base + copied..base + raw.len(),
        ));
    }
    DecodedText {
        text: decoded,
        offsets: OffsetMap::new(runs),
    }
}

/// Each character `raw` reads as by `rules`, with the source bytes it was read
/// from: all of a character reference's spelling, any other character's own.
///
/// `raw`'s first byte sits at `base` in its source.
#[cfg(feature = "html")]
pub(crate) fn decoded_chars(
    raw: &str,
    base: usize,
    rules: CharacterReferences,
) -> impl Iterator<Item = (char, Range<usize>)> + '_ {
    let mut tokens = references(raw, rules).peekable();
    // The reference being read, and how many of its characters have been.
    let mut reading: Option<(Token, usize)> = None;
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            if let Some((Token { range, text }, read)) = &mut reading {
                if let Some(c) = text.chars().nth(*read) {
                    *read += 1;
                    return Some((c, base + range.start..base + range.end));
                }
                at = range.end;
                reading = None;
            }
            let next = tokens.peek().map_or(raw.len(), |token| token.range.start);
            if at < next {
                let c = raw[at..].chars().next()?;
                let start = at;
                at += c.len_utf8();
                return Some((c, base + start..base + at));
            }
            reading = Some((tokens.next()?, 0));
        }
    })
}

/// Each character reference of `raw` that decodes by `rules`, in order, its
/// range from its `&`.
fn references(raw: &str, rules: CharacterReferences) -> impl Iterator<Item = Token> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        while let Some(amp) = raw[at..].find('&').map(|i| at + i) {
            at = amp + 1;
            if let Some((text, len)) = rules.decode(&raw[at..]) {
                at += len;
                return Some(Token {
                    range: amp..at,
                    text,
                });
            }
        }
        None
    })
}

/// The length of the longest HTML5 character reference name,
/// `CounterClockwiseContourIntegral`.
const LONGEST_NAME: usize = 31;

/// The character an HTML numeric reference to `code` stands for: a C1 control
/// code reads as its Windows-1252 character, and a null, a surrogate, or a code
/// past Unicode as U+FFFD.
fn html_numeric(code: u32) -> char {
    let c1 = code
        .checked_sub(0x80)
        .and_then(|at| C1_REPLACEMENTS.get(at as usize));
    if let Some(&Some(character)) = c1 {
        return character;
    }
    char::from_u32(code)
        .filter(|c| *c != '\0')
        .unwrap_or('\u{FFFD}')
}

// With the `html` feature, C1 codes are read by the table the HTML parser reads
// them by.
#[cfg(feature = "html")]
use html5ever::data::C1_REPLACEMENTS;

/// The characters an HTML numeric reference to a C1 control code (`0x80` to
/// `0x9F`) reads as, by its Windows-1252 character (WHATWG HTML §13.2.5.80);
/// `None` where it reads as itself.
#[cfg(not(feature = "html"))]
const C1_REPLACEMENTS: [Option<char>; 32] = [
    Some('\u{20AC}'),
    None,
    Some('\u{201A}'),
    Some('\u{0192}'),
    Some('\u{201E}'),
    Some('\u{2026}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{02C6}'),
    Some('\u{2030}'),
    Some('\u{0160}'),
    Some('\u{2039}'),
    Some('\u{0152}'),
    None,
    Some('\u{017D}'),
    None,
    None,
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2022}'),
    Some('\u{2013}'),
    Some('\u{2014}'),
    Some('\u{02DC}'),
    Some('\u{2122}'),
    Some('\u{0161}'),
    Some('\u{203A}'),
    Some('\u{0153}'),
    None,
    Some('\u{017E}'),
    Some('\u{0178}'),
];

/// Where in `kept`, written after `written`, a `>` closes a `]]>`.
///
/// A `]]>` is not allowed in text, so a writer joining the two writes that `>`
/// as a reference: the one past the `]`s `kept` opens with, when `written` ends
/// in the rest. A cut between two stretches of text can join `]` to `]>`; no
/// tag ends in `]`, so such a join is always in text.
#[must_use]
pub fn joined_close(written: &str, kept: &str) -> Option<usize> {
    let lead = kept.bytes().take_while(|&b| b == b']').count();
    if kept.as_bytes().get(lead) != Some(&b'>') {
        return None;
    }
    let before = written
        .bytes()
        .rev()
        .take(2)
        .take_while(|&b| b == b']')
        .count();
    (before > 0 && before + lead >= 2).then_some(lead)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `Alice &amp; Bob` map at offset 100: identity "Alice " (0..6 ↔
    /// 100..106), the atomic `&amp;` (decoded `&` at 6..7 ↔ raw 106..111), and
    /// identity " Bob" (7..11 ↔ 111..115).
    fn alice_amp_bob() -> OffsetMap {
        OffsetMap::new(vec![
            OffsetRun::identity(0..6, 100..106),
            OffsetRun::entity(6..7, 106..111),
            OffsetRun::identity(7..11, 111..115),
        ])
    }

    #[test]
    fn a_named_reference_decodes_to_an_atomic_run_between_identity_runs() {
        assert_eq!(
            decode_references("Alice &amp; Bob", 100, CharacterReferences::Xml),
            DecodedText {
                text: "Alice & Bob".into(),
                offsets: alice_amp_bob(),
            }
        );
    }

    #[test]
    fn numeric_references_decode_in_either_dialect() {
        for rules in [CharacterReferences::Xml, CharacterReferences::Html] {
            let DecodedText { text, offsets } = decode_references("A&#46;B&#x40;C", 0, rules);
            assert_eq!(text, "A.B@C");
            assert_eq!(offsets.raw_ranges(1..2), vec![1..6]);
            assert_eq!(offsets.raw_ranges(0..5), vec![0..14]);
        }
    }

    #[test]
    fn a_reference_that_does_not_decode_stays_as_text() {
        for raw in [
            "a & b",
            "AT&T; x",
            "&unknown; x",
            "&#xZZ; x",
            "&#0; x",
            "&#58x",
            "&copy; x",
        ] {
            assert_eq!(
                decode_references(raw, 0, CharacterReferences::Xml),
                DecodedText {
                    text: raw.into(),
                    offsets: OffsetMap::identity(0, raw.len()),
                }
            );
        }
    }

    #[test]
    fn a_name_longer_than_any_reference_stays_as_text() {
        let raw = format!("&{};", "a".repeat(LONGEST_NAME + 1));
        assert_eq!(
            decode_references(&raw, 0, CharacterReferences::Xml).text,
            raw
        );
    }

    #[cfg(feature = "html")]
    #[test]
    fn html_reads_references_as_a_browser_does() {
        let rules = CharacterReferences::Html;
        let decode = |raw| decode_references(raw, 0, rules).text;
        assert_eq!(decode("javascript&colon;x"), "javascript:x");
        assert_eq!(decode("jav&Tab;ascript:x"), "jav\tascript:x");
        // A numeric reference may omit its `;`.
        assert_eq!(decode("javascript&#58x"), "javascript:x");
        assert_eq!(decode("javascript&#x3Ax"), "javascript:x");
        // A name may stand for two characters.
        assert_eq!(decode("&Amacr;&NotEqualTilde;"), "\u{100}\u{2242}\u{338}");
        // A prefix of a name is none.
        assert_eq!(decode("&am; &ama;"), "&am; &ama;");
        // C1 codes read as Windows-1252; null, surrogate, and out-of-range
        // codes as U+FFFD.
        assert_eq!(decode("&#128;&#x9F;"), "\u{20AC}\u{0178}");
        assert_eq!(
            decode("&#0;&#xD800;&#99999999999;"),
            "\u{FFFD}\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn a_close_a_join_makes_is_found() {
        assert_eq!(joined_close("a]]", ">b"), Some(0));
        assert_eq!(joined_close("a]", "]>b"), Some(1));
        assert_eq!(joined_close("a]", ">b"), None);
        assert_eq!(joined_close("a", "]]>b"), None);
        assert_eq!(joined_close("a]]", "b>"), None);
    }
}
