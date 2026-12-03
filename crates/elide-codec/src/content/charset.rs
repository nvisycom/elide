//! [`Charset`]: how a text format's bytes are read as text, and its text
//! written back as bytes in the same charset.
//!
//! A text format (plain text, CSV, JSON, HTML, XML) works on UTF-8 text, but
//! its content may be in any charset. Read finds which: a byte-order mark,
//! the `charset` its content type declares, the declaration the document
//! makes of itself (an HTML `<meta charset>`, an XML declaration), UTF-8 when
//! the bytes are valid UTF-8, and else a guess from the bytes. Write puts the
//! text back in that charset, the byte-order mark included, so a document
//! comes out in the charset it came in, its own declaration still true.
//!
//! A redaction can write a character the charset lacks. A format escapes it
//! where it lands, asking [`Charset::has`]: markup writes a character
//! reference, JSON a `\u` escape. Text still holding one (plain text, which
//! has no escape) is written in UTF-8 only when it came with a content type,
//! which can then declare the new charset.

use std::borrow::Cow;
use std::collections::HashMap;
use std::iter;
#[cfg(feature = "extract")]
use std::ops::Range;
use std::result::Result as StdResult;

use bytes::Bytes;
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use elide_core::modality::text::TextReplacement;
use elide_core::{Error, Result};
use encoding_rs::{
    BIG5, Encoding, ISO_2022_JP, SHIFT_JIS, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252,
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::ContentData;
#[cfg(feature = "extract")]
use crate::extract::{OffsetMap, OffsetRun, RunKind};

/// The labels of US-ASCII. The Encoding Standard reads them as windows-1252,
/// which writes bytes ASCII has not, so they are told apart.
const ASCII_LABELS: [&str; 7] = [
    "us-ascii",
    "ascii",
    "ansi_x3.4-1968",
    "iso646-us",
    "iso-ir-6",
    "us",
    "csascii",
];

/// The charset of a text format's content: how it was read, and how its text
/// is written back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Charset {
    /// The encoding the bytes are in.
    encoding: &'static Encoding,
    /// Whether it is US-ASCII, which writes only ASCII.
    ascii: bool,
    /// Whether the content opened with a byte-order mark, written back.
    bom: bool,
    /// How the charset was found.
    source: CharsetSource,
    /// The content type the content was declared with, if any: written back
    /// as declared, or declaring UTF-8 when the text moved to it.
    content_type: Option<String>,
}

/// How a [`Charset`] was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub enum CharsetSource {
    /// The content's byte-order mark.
    ByteOrderMark,
    /// The `charset` its content type declares.
    ContentType,
    /// The declaration the document makes of itself.
    Document,
    /// Nothing declared it, and the bytes are valid UTF-8.
    Utf8,
    /// Nothing declared it, and the bytes are not UTF-8: guessed from them.
    Guessed,
}

impl Charset {
    /// UTF-8, declared by nothing.
    #[must_use]
    pub fn utf8() -> Self {
        Self {
            encoding: UTF_8,
            ascii: false,
            bom: false,
            source: CharsetSource::Utf8,
            content_type: None,
        }
    }

    /// Read `content` as text, and the charset it is in. `in_document` is the
    /// charset label the document declares of itself, if its format reads one.
    ///
    /// # Errors
    ///
    /// [`CapabilityUnavailable`] for a declared charset no decoder reads,
    /// [`MalformedInput`] for bytes that are not valid in their charset, or,
    /// declaring none and not UTF-8, hold control characters no text has.
    ///
    /// [`CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub fn read(content: &ContentData, in_document: Option<&str>) -> Result<(String, Self)> {
        let bytes = content.as_bytes();
        let declared = content.content_type();
        let (mut charset, body) = if let Some((encoding, len)) = Encoding::for_bom(bytes) {
            let charset = Self {
                bom: true,
                ..Self::of(encoding, false, CharsetSource::ByteOrderMark)
            };
            (charset, &bytes[len..])
        } else if let Some(label) = declared.and_then(charset_param) {
            (
                Self::labelled(&label, bytes, CharsetSource::ContentType)?,
                bytes,
            )
        } else if let Some(label) = in_document {
            (
                Self::labelled(label, bytes, CharsetSource::Document)?,
                bytes,
            )
        } else if str::from_utf8(bytes).is_ok() {
            (Self::utf8(), bytes)
        } else if is_binary(bytes) {
            return Err(Error::malformed(
                "the content is neither UTF-8 nor text in a charset: it holds control \
                 characters no text has",
            ));
        } else {
            let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
            detector.feed(bytes, true);
            let encoding = detector.guess(None, Utf8Detection::Deny);
            (Self::of(encoding, false, CharsetSource::Guessed), bytes)
        };
        // A byte-order mark outranks the content type's `charset`, which then
        // declares what the content is in; so does what bytes past ASCII under
        // an ASCII label are read as.
        charset.content_type = declared.map(|declared| match charset_param(declared) {
            Some(label) if charset.bom && !names(&label, charset.encoding) => {
                with_charset_param(declared, charset.encoding.name())
            }
            Some(label) if is_ascii_label(&label) && !charset.ascii => {
                with_charset_param(declared, charset.encoding.name())
            }
            _ => declared.to_owned(),
        });
        Ok((decode(charset.encoding, body)?, charset))
    }

    /// The charset `encoding`, found by `source`.
    fn of(encoding: &'static Encoding, ascii: bool, source: CharsetSource) -> Self {
        Self {
            encoding,
            ascii,
            bom: false,
            source,
            content_type: None,
        }
    }

    /// The charset `label` names, of content `bytes`, found by `source`.
    fn labelled(label: &str, bytes: &[u8], source: CharsetSource) -> Result<Self> {
        let label = label.trim();
        if is_ascii_label(label) {
            // Bytes past ASCII under an ASCII label are read as the superset
            // the label is taken for, and so written back.
            return Ok(Self::of(WINDOWS_1252, bytes.is_ascii(), source));
        }
        // `UTF-16` alone, with no byte-order mark (which is read before any
        // label), is big-endian (RFC 2781 §4.3), where the Encoding Standard
        // takes it for little-endian.
        if label.eq_ignore_ascii_case("utf-16") {
            return Ok(Self::of(UTF_16BE, false, source));
        }
        Encoding::for_label(label.as_bytes())
            .filter(|&encoding| encoding.output_encoding() == encoding || is_utf16(encoding))
            .map(|encoding| Self::of(encoding, false, source))
            .ok_or_else(|| {
                Error::capability_unavailable(format!("charset `{label}` cannot be read"))
            })
    }

    /// Whether `label` names a charset [`read`](Self::read) decodes, so a
    /// declaration of it is one to follow.
    #[must_use]
    pub fn reads(label: &str) -> bool {
        Self::labelled(label, b"", CharsetSource::Document).is_ok()
    }

    /// The charset's name: `UTF-8`, `windows-1252`, `Shift_JIS`, `US-ASCII`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        if self.ascii {
            "US-ASCII"
        } else {
            self.encoding.name()
        }
    }

    /// How the charset was found.
    #[must_use]
    pub fn source(&self) -> CharsetSource {
        self.source
    }

    /// Whether the text was read after a byte-order mark, which is written
    /// back before it and outranks any charset it declares.
    #[must_use]
    pub fn has_bom(&self) -> bool {
        self.bom
    }

    /// Whether `label` names this charset, so a declaration of it agrees
    /// with how the text is written.
    #[must_use]
    pub fn is_named(&self, label: &str) -> bool {
        names(label, self.encoding)
    }

    /// Where the text [`read`](Self::read) from `bytes` lies in them: each
    /// stretch of the text mapped onto the bytes it was read from, past the
    /// byte-order mark.
    ///
    /// ASCII a single byte reads as is mapped one-for-one; every other
    /// character maps atomically onto all the bytes it was read from, an
    /// escape sequence switching its run (ISO-2022-JP) included.
    #[cfg(feature = "extract")]
    #[must_use]
    pub fn offsets(&self, bytes: &[u8]) -> OffsetMap {
        let base = if self.bom {
            Encoding::for_bom(bytes).map_or(0, |(_, len)| len)
        } else {
            0
        };
        let body = &bytes[base.min(bytes.len())..];
        let mut runs: Vec<OffsetRun> = Vec::new();
        if self.encoding == UTF_8 {
            // Read as it stands: each character is its own bytes.
            let text = str::from_utf8(body).unwrap_or_default();
            for (at, c) in text.char_indices() {
                read_from(
                    &mut runs,
                    at..at + c.len_utf8(),
                    base + at..base + at + c.len_utf8(),
                );
            }
            return OffsetMap::new(runs);
        }
        let mut decoder = self.encoding.new_decoder_without_bom_handling();
        let (mut text, mut from) = (0, base);
        let mut out = [0; 16];
        for (at, byte) in body.iter().enumerate() {
            let last = at + 1 == body.len();
            let (_, _, written) =
                decoder.decode_to_utf8_without_replacement(&[*byte], &mut out, last);
            if written == 0 {
                continue;
            }
            read_from(&mut runs, text..text + written, from..base + at + 1);
            (text, from) = (text + written, base + at + 1);
        }
        OffsetMap::new(runs)
    }

    /// Whether `label` names UTF-8, by any of its labels.
    #[must_use]
    pub fn names_utf8(label: &str) -> bool {
        names(label, UTF_8)
    }

    /// Whether the charset is UTF-8.
    #[must_use]
    pub fn is_utf8(&self) -> bool {
        self.encoding == UTF_8
    }

    /// Whether this charset writes `c` as itself, so it reads back as `c`.
    ///
    /// A format writing a character the charset lacks escapes it where it
    /// lands, as only it knows how: a character reference in HTML and XML, a
    /// `\u` escape in a JSON string.
    #[must_use]
    pub fn has(&self, c: char) -> bool {
        if self.ascii {
            return c.is_ascii();
        }
        match self.encoding {
            e if e == UTF_8 || is_utf16(e) => true,
            encoding => writes(encoding, c),
        }
    }

    /// `text` with each cover mark ([`TextReplacement::MARK`]) drawn as `#`
    /// when this charset lacks it, for a format that has no escape for it
    /// (plain text, a markup comment). A charset without the mark could not
    /// have read one, so each in `text` is a cover's.
    #[must_use]
    pub fn drawn<'t>(&self, text: &'t str) -> Cow<'t, str> {
        if self.has(TextReplacement::MARK) || !text.contains(TextReplacement::MARK) {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(text.replace(TextReplacement::MARK, DRAWN_MARK))
        }
    }

    /// `text` written in this charset, as content, under the content type the
    /// content was declared with.
    ///
    /// Text holding a character the charset lacks (one its format could not
    /// escape) is written in UTF-8 instead when the content came with a
    /// content type, which the output's then declares UTF-8 in.
    ///
    /// # Errors
    ///
    /// [`Redaction`](elide_core::ErrorKind::Redaction) for a character the
    /// charset lacks when the content came with no content type, as nothing
    /// could tell a reader the charset changed.
    pub fn write(&self, text: &str) -> Result<ContentData> {
        let (bytes, utf8) = match self.encoded(text) {
            Ok(bytes) => (bytes, false),
            Err(_) if self.content_type.is_some() => (text.as_bytes().to_vec(), true),
            Err(c) => {
                return Err(Error::redaction(format!(
                    "the text's charset {} has no `{c}`, and no content type can declare \
                     another",
                    self.name()
                )));
            }
        };
        // Bytes a reader takes for a byte-order mark would be read as one, and
        // the text they open lost. The source could not open with them
        // unmarked, so a redaction wrote them.
        if !self.bom && Encoding::for_bom(&bytes).is_some() {
            return Err(Error::redaction(
                "the redacted text would open with bytes read as a byte-order mark",
            ));
        }
        let content = ContentData::new(Bytes::from(bytes));
        Ok(match &self.content_type {
            Some(content_type) if utf8 => {
                content.with_content_type(with_charset_param(content_type, UTF_8.name()))
            }
            // A content type that declared no charset declares the one the
            // text is written in, so it is read back in it, not as UTF-8 its
            // bytes may now be valid as, nor on another guess.
            Some(content_type) if charset_param(content_type).is_none() && !self.is_utf8() => {
                content.with_content_type(with_charset_param(content_type, self.name()))
            }
            Some(content_type) => content.with_content_type(content_type.clone()),
            None => content,
        })
    }

    /// `text` in this charset, its byte-order mark first if it had one; the
    /// first character it lacks, or would write as another (Shift_JIS writes
    /// `¥` as the byte that reads `\`), if any.
    fn encoded(&self, text: &str) -> StdResult<Vec<u8>, char> {
        let mut out = Vec::with_capacity(text.len() + 4);
        if self.bom {
            out.extend_from_slice(match self.encoding {
                e if e == UTF_16LE => b"\xFF\xFE",
                e if e == UTF_16BE => b"\xFE\xFF",
                _ => b"\xEF\xBB\xBF",
            });
        }
        if self.ascii {
            return match text.chars().find(|c| !c.is_ascii()) {
                Some(c) => Err(c),
                None => {
                    out.extend_from_slice(text.as_bytes());
                    Ok(out)
                }
            };
        }
        match self.encoding {
            e if e == UTF_8 => out.extend_from_slice(text.as_bytes()),
            e if e == UTF_16LE => out.extend(text.encode_utf16().flat_map(u16::to_le_bytes)),
            e if e == UTF_16BE => out.extend(text.encode_utf16().flat_map(u16::to_be_bytes)),
            encoding => {
                let mut checked = HashMap::new();
                let mut lacks = |c: char| {
                    if c.is_ascii() {
                        !writes(encoding, c)
                    } else {
                        !*checked.entry(c).or_insert_with(|| writes(encoding, c))
                    }
                };
                // A pair Big5 writes as one sequence is written whole, though
                // it writes neither character alone.
                let mut chars = text.chars().peekable();
                while let Some(c) = chars.next() {
                    if chars
                        .peek()
                        .is_some_and(|&mark| combined(encoding, c, mark).is_some())
                    {
                        chars.next();
                    } else if lacks(c) {
                        return Err(c);
                    }
                }
                encode_into(encoding, text, &mut out);
            }
        }
        Ok(out)
    }
}

/// Add to `runs` that the text `decoded` was read from the bytes `raw`: an
/// ASCII byte read as itself one-for-one, joined to the stretch before it,
/// and any other character atomically.
#[cfg(feature = "extract")]
fn read_from(runs: &mut Vec<OffsetRun>, decoded: Range<usize>, raw: Range<usize>) {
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

/// The mark [`Charset::drawn`] draws a cover with in a charset without
/// [`TextReplacement::MARK`]: ASCII, which every charset text is read in has.
const DRAWN_MARK: &str = "#";

/// Whether `encoding` is UTF-16, which is read and written here, though the
/// Encoding Standard writes it as UTF-8.
fn is_utf16(encoding: &'static Encoding) -> bool {
    encoding == UTF_16LE || encoding == UTF_16BE
}

/// Whether `bytes` holds a control character no text uses (NUL, and every C0
/// control but tab, the line breaks, form feed, and the escape ISO-2022
/// shifts with), so is not text to guess a charset for.
fn is_binary(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .any(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | 0x0B | 0x0C | b'\r' | 0x1B))
}

/// `bytes`, in `encoding`, as text.
fn decode(encoding: &'static Encoding, bytes: &[u8]) -> Result<String> {
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(Cow::into_owned)
        .ok_or_else(|| Error::malformed(format!("the text is not valid {}", encoding.name())))
}

/// Whether `encoding` writes `c` as itself: every ASCII character but the
/// escape and the shifts ISO-2022-JP switches its runs with, and past ASCII
/// what [round-trips](round_trips) or Shift_JIS reads from its user-defined
/// area.
fn writes(encoding: &'static Encoding, c: char) -> bool {
    if encoding == ISO_2022_JP && matches!(c, '\x0E' | '\x0F' | '\x1B') {
        return false;
    }
    c.is_ascii() || round_trips(encoding, c) || user_defined(encoding, c).is_some()
}

/// `text`, every character of which `encoding` [writes](writes) (alone or,
/// in Big5, [combined](combined) with the one before it), written in it after
/// `out`.
fn encode_into(encoding: &'static Encoding, text: &str, out: &mut Vec<u8>) {
    // Each character written as the encoder would not: the stretch before it
    // is encoded as a run, then its own bytes.
    let mut from = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|&(_, next)| next);
        let (bytes, len) = if let Some(bytes) = user_defined(encoding, c) {
            (bytes, c.len_utf8())
        } else if let Some((bytes, mark)) =
            next.and_then(|next| Some((combined(encoding, c, next)?, next)))
        {
            chars.next();
            (bytes, c.len_utf8() + mark.len_utf8())
        } else {
            continue;
        };
        out.extend_from_slice(&encoding.encode(&text[from..at]).0);
        out.extend_from_slice(&bytes);
        from = at + len;
    }
    out.extend_from_slice(&encoding.encode(&text[from..]).0);
}

/// The bytes Big5 reads as `base` and the combining `mark` after it, the
/// four sequences its decoder reads one pair of bytes as and its encoder
/// does not write (Ê and ê with a macron or a caron).
fn combined(encoding: &'static Encoding, base: char, mark: char) -> Option<[u8; 2]> {
    if encoding != BIG5 {
        return None;
    }
    Some(match (base, mark) {
        ('\u{CA}', '\u{304}') => [0x88, 0x62],
        ('\u{CA}', '\u{30C}') => [0x88, 0x64],
        ('\u{EA}', '\u{304}') => [0x88, 0xA3],
        ('\u{EA}', '\u{30C}') => [0x88, 0xA5],
        _ => return None,
    })
}

/// The bytes Shift_JIS reads as `c` in its user-defined area (lead bytes
/// `F0` to `F9`), which the Encoding Standard decodes to U+E000 to U+E757 but
/// does not encode: the inverse of its decoder there, so text read from that
/// area is written back as it came.
fn user_defined(encoding: &'static Encoding, c: char) -> Option<[u8; 2]> {
    if encoding != SHIFT_JIS || !('\u{E000}'..='\u{E757}').contains(&c) {
        return None;
    }
    // The decoder's pointer for the pair: 188 trail bytes a lead byte, the
    // area's first pointer 8836 (lead `F0`, trail `40`).
    let pointer = u32::from(c) - 0xE000 + 8836;
    let lead = pointer / 188 + 0xC1;
    let trail = pointer % 188;
    let trail = trail + if trail < 0x3F { 0x40 } else { 0x41 };
    Some([u8::try_from(lead).ok()?, u8::try_from(trail).ok()?])
}

/// Whether `encoding` has `c` and reads it back as `c`.
fn round_trips(encoding: &'static Encoding, c: char) -> bool {
    let mut buf = [0; 4];
    let (bytes, _, unmappable) = encoding.encode(c.encode_utf8(&mut buf));
    if unmappable {
        return false;
    }
    let (text, malformed) = encoding.decode_without_bom_handling(&bytes);
    !malformed && text.chars().eq([c])
}

/// The value of the `charset` parameter of `content_type`, unquoted, its
/// quoted pairs read (`"utf\-8"` is `utf-8`), and without the comments RFC
/// 2045 lets surround it (`us-ascii (Plain text)`).
pub fn charset_param(content_type: &str) -> Option<Cow<'_, str>> {
    segments(content_type).skip(1).find_map(|param| {
        let (name, value) = param.split_once('=')?;
        is_charset_name(name)
            .then(|| param_value(value))
            .filter(|value| !value.is_empty())
    })
}

/// Whether the parameter name `name`, the comments around it aside
/// (`charset (source) =`), is `charset`.
fn is_charset_name(name: &str) -> bool {
    let mut bare = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('(') {
        bare.push_str(&rest[..open]);
        rest = skip_comment(&rest[open..]);
    }
    bare.push_str(rest);
    bare.trim().eq_ignore_ascii_case("charset")
}

/// Whether `label` names US-ASCII, which the Encoding Standard reads as
/// windows-1252.
fn is_ascii_label(label: &str) -> bool {
    let label = label.trim();
    ASCII_LABELS
        .iter()
        .any(|ascii| ascii.eq_ignore_ascii_case(label))
}

/// A parameter's `value`: its quoted string's contents, quoted pairs read, or
/// its token, past any comments before it and up to any after it.
fn param_value(value: &str) -> Cow<'_, str> {
    let mut rest = value.trim_start();
    while rest.starts_with('(') {
        rest = skip_comment(rest).trim_start();
    }
    if let Some(quoted) = rest.strip_prefix('"') {
        let mut escaped = false;
        let end = quoted
            .char_indices()
            .find_map(|(at, c)| match c {
                _ if escaped => {
                    escaped = false;
                    None
                }
                '\\' => {
                    escaped = true;
                    None
                }
                '"' => Some(at),
                _ => None,
            })
            .unwrap_or(quoted.len());
        let quoted = &quoted[..end];
        if !quoted.contains('\\') {
            return Cow::Borrowed(quoted);
        }
        let mut chars = quoted.chars();
        let mut out = String::with_capacity(quoted.len());
        while let Some(c) = chars.next() {
            out.extend(if c == '\\' { chars.next() } else { Some(c) });
        }
        return Cow::Owned(out);
    }
    let end = rest
        .find(|c: char| c.is_ascii_whitespace() || c == '(')
        .unwrap_or(rest.len());
    Cow::Borrowed(&rest[..end])
}

/// `text`, which opens a comment, past that comment, nested ones and
/// quoted pairs within it included.
fn skip_comment(text: &str) -> &str {
    let (mut depth, mut escaped) = (0usize, false);
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &text[at + 1..];
                }
            }
            _ => {}
        }
    }
    ""
}

/// `content_type` with its `charset` parameter set to `charset`, every other
/// parameter as written.
fn with_charset_param(content_type: &str, charset: &str) -> String {
    let mut parts = segments(content_type);
    let mut out = parts.next().unwrap_or_default().trim().to_owned();
    for param in parts {
        let is_charset = param
            .split_once('=')
            .is_some_and(|(name, _)| is_charset_name(name));
        if !is_charset && !param.trim().is_empty() {
            out.push_str("; ");
            out.push_str(param.trim());
        }
    }
    out.push_str("; charset=");
    out.push_str(charset);
    out
}

/// Whether the charset `label` names `encoding`: `UTF-16` alone names either
/// byte order, which a byte-order mark tells apart (RFC 2781).
fn names(label: &str, encoding: &'static Encoding) -> bool {
    let label = label.trim();
    Encoding::for_label(label.as_bytes()) == Some(encoding)
        || (label.eq_ignore_ascii_case("utf-16") && is_utf16(encoding))
}

/// The `;`-separated segments of `content_type`, its type then each
/// parameter, a `;` inside a quoted value or a comment not separating them.
fn segments(content_type: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(content_type);
    iter::from_fn(move || {
        let text = rest?;
        // Inside a quoted string or a comment (RFC 2045 lets one stand between
        // tokens, nested), a `;` separates nothing.
        let (mut quoted, mut escaped, mut depth) = (false, false, 0usize);
        for (at, c) in text.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' if quoted || depth > 0 => escaped = true,
                '"' if depth == 0 => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => depth = depth.saturating_sub(1),
                ';' if !quoted && depth == 0 => {
                    rest = Some(&text[at + 1..]);
                    return Some(&text[..at]);
                }
                _ => {}
            }
        }
        rest = None;
        Some(text)
    })
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "extract")]
    use std::ops::Range;

    use super::*;

    fn read(bytes: &'static [u8], content_type: Option<&'static str>) -> (String, Charset) {
        let mut content = ContentData::new(Bytes::from_static(bytes));
        if let Some(content_type) = content_type {
            content = content.with_content_type(content_type);
        }
        Charset::read(&content, None).unwrap()
    }

    #[cfg(feature = "extract")]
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

    #[cfg(feature = "extract")]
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

    #[cfg(feature = "extract")]
    #[test]
    fn an_escape_sequence_maps_with_the_character_after_it() {
        // `ESC $ B` switches to JIS X 0208, `ESC ( B` back to ASCII.
        let jis = b"a\x1b$B5~\x1b(Bb";
        let content_type = Some("text/plain; charset=iso-2022-jp");
        assert_eq!(raw_of(jis, content_type, "\u{4eac}"), 1..6);
        assert_eq!(raw_of(jis, content_type, "b"), 6..10);
    }

    #[test]
    fn utf8_is_read_when_nothing_declares_a_charset() {
        let (text, charset) = read("Zoë".as_bytes(), None);
        assert_eq!(
            (text.as_str(), charset.source()),
            ("Zoë", CharsetSource::Utf8)
        );
    }

    #[test]
    fn a_byte_order_mark_comes_first_and_is_written_back() {
        let (text, charset) = read(b"\xFF\xFEZ\x00o\x00", Some("text/plain; charset=latin1"));
        assert_eq!(text, "Zo");
        assert_eq!(
            (charset.name(), charset.source()),
            ("UTF-16LE", CharsetSource::ByteOrderMark)
        );
        let out = charset.write("Zoë").unwrap();
        assert_eq!(out.as_bytes(), b"\xFF\xFEZ\x00o\x00\xEB\x00");
    }

    #[test]
    fn the_content_type_comes_before_the_document() {
        let content = ContentData::new(Bytes::from_static(b"caf\xE9"))
            .with_content_type("text/plain; charset=\"ISO-8859-1\"");
        let (text, charset) = Charset::read(&content, Some("utf-8")).unwrap();
        assert_eq!(text, "café");
        assert_eq!(charset.source(), CharsetSource::ContentType);
    }

    #[test]
    fn the_document_declaration_is_read() {
        let content = ContentData::new(Bytes::from_static(b"\x82\xa0"));
        let (text, charset) = Charset::read(&content, Some("shift_jis")).unwrap();
        assert_eq!(text, "あ");
        assert_eq!(charset.source(), CharsetSource::Document);
    }

    #[test]
    fn undeclared_legacy_bytes_are_guessed() {
        let (text, charset) = read(b"Gr\xFC\xDFe aus K\xF6ln, sch\xF6ne Gr\xFC\xDFe", None);
        assert_eq!(text, "Grüße aus Köln, schöne Grüße");
        assert_eq!(charset.source(), CharsetSource::Guessed);
        assert_eq!(charset.name(), "windows-1252");
    }

    #[test]
    fn binary_bytes_are_not_guessed_as_text() {
        let content = ContentData::new(Bytes::from_static(b"\x89PNG\r\n\x1a\n\x00\x00"));
        assert!(Charset::read(&content, None).is_err());
    }

    #[test]
    fn invalid_bytes_and_unknown_charsets_are_refused() {
        let content = ContentData::new(Bytes::from_static(b"\xFF"))
            .with_content_type("text/plain; charset=utf-8");
        assert!(Charset::read(&content, None).is_err());
        let content = ContentData::from_text("x").with_content_type("text/plain; charset=utf-7");
        assert!(Charset::read(&content, None).is_err());
    }

    #[test]
    fn unchanged_text_is_written_as_read() {
        for (bytes, label) in [
            (&b"caf\xE9"[..], "iso-8859-1"),
            (b"\x1b$B$3$s$K$A$O\x1b(B", "iso-2022-jp"),
            (b"\x82\xa0\x82\xa2", "shift_jis"),
            (b"Zo\xC3\xAB", "utf-8"),
        ] {
            let content = ContentData::new(Bytes::copy_from_slice(bytes))
                .with_content_type(format!("text/plain; charset={label}"));
            let (text, charset) = Charset::read(&content, None).unwrap();
            let out = charset.write(&text).unwrap();
            assert_eq!(out.as_bytes(), bytes, "{label}");
        }
    }

    #[test]
    fn a_charset_has_what_reads_back_as_itself() {
        let (_, latin1) = read(b"caf\xE9", Some("text/html; charset=iso-8859-1"));
        assert!(latin1.has('é') && latin1.has('a'));
        assert!(!latin1.has('日'));
        let (_, shift_jis) = read(b"x", Some("text/plain; charset=shift_jis"));
        // Shift_JIS writes `¥` as the byte that reads `\`.
        assert!(!shift_jis.has('¥'));
        assert!(shift_jis.has('日') && shift_jis.has('\\'));
        assert!(Charset::utf8().has('😀'));
        let (_, ascii) = read(b"x", Some("text/plain; charset=us-ascii"));
        assert!(!ascii.has('é'));
    }

    #[test]
    fn a_character_written_as_another_redeclares() {
        let (_, charset) = read(b"x", Some("text/plain; charset=shift_jis"));
        let out = charset.write("¥").unwrap();
        assert_eq!(out.as_bytes(), "¥".as_bytes());
        assert_eq!(out.content_type(), Some("text/plain; charset=UTF-8"));
    }

    #[test]
    fn iso_2022_jp_writes_ascii_between_its_runs() {
        let (_, charset) = read(b"x", Some("text/html; charset=iso-2022-jp"));
        let out = charset.write("こ&#128512;こ").unwrap();
        assert_eq!(out.as_bytes(), b"\x1b$B$3\x1b(B&#128512;\x1b$B$3\x1b(B");
    }

    #[test]
    fn iso_2022_jp_lacks_the_controls_it_shifts_with() {
        let (_, charset) = read(b"x", Some("text/plain; charset=iso-2022-jp"));
        assert!(charset.has('A') && !charset.has('\x1B') && !charset.has('\x0E'));
        let out = charset.write("a\x1Bb").unwrap();
        assert_eq!(out.as_bytes(), b"a\x1Bb");
        assert_eq!(out.content_type(), Some("text/plain; charset=UTF-8"));
    }

    #[test]
    fn a_charset_without_the_cover_mark_draws_its_own() {
        let (_, latin1) = read(b"x", Some("text/plain; charset=latin1"));
        assert_eq!(latin1.drawn("Né ██ x"), "Né ## x");
        assert_eq!(Charset::utf8().drawn("██"), "██");
    }

    #[test]
    fn plain_text_moves_to_utf8_only_under_a_content_type() {
        let (_, charset) = read(b"Zoe", Some("text/plain; charset=us-ascii; format=flowed"));
        let out = charset.write("Zoë").unwrap();
        assert_eq!(out.as_bytes(), "Zoë".as_bytes());
        assert_eq!(
            out.content_type(),
            Some("text/plain; format=flowed; charset=UTF-8")
        );
        let unchanged = charset.write("Zoe").unwrap();
        assert_eq!(
            unchanged.content_type(),
            Some("text/plain; charset=us-ascii; format=flowed")
        );
        let (_, undeclared) = read(b"Gr\xFC\xDFe aus K\xF6ln", Some("text/plain"));
        let out = undeclared.write("日").unwrap();
        assert_eq!(out.content_type(), Some("text/plain; charset=UTF-8"));
        let (_, guessed) = read(b"Gr\xFC\xDFe aus K\xF6ln", None);
        assert!(guessed.write("日").is_err());
    }

    #[test]
    fn a_byte_order_mark_redeclares_a_charset_it_overrides() {
        let content = ContentData::new(Bytes::from_static(b"\xFF\xFEh\0i\0"))
            .with_content_type("text/plain; charset=iso-8859-1");
        let (text, charset) = Charset::read(&content, None).unwrap();
        assert_eq!(text, "hi");
        let out = charset.write(&text).unwrap();
        assert_eq!(out.content_type(), Some("text/plain; charset=UTF-16LE"));
        assert_eq!(out.as_bytes(), b"\xFF\xFEh\0i\0");

        let agreeing = ContentData::new(Bytes::from_static(b"\xFE\xFF\0h"))
            .with_content_type("text/plain; charset=utf-16");
        let (_, charset) = Charset::read(&agreeing, None).unwrap();
        let out = charset.write("h").unwrap();
        assert_eq!(out.content_type(), Some("text/plain; charset=utf-16"));
    }

    #[test]
    fn a_semicolon_in_a_quoted_parameter_separates_nothing() {
        let content_type = "text/plain; name=\"a; charset=bogus\"; charset=utf-8";
        assert_eq!(charset_param(content_type).as_deref(), Some("utf-8"));
        assert_eq!(
            with_charset_param("text/plain; name=\"a;b.txt\"", "UTF-8"),
            "text/plain; name=\"a;b.txt\"; charset=UTF-8"
        );
    }

    #[test]
    fn a_charset_label_is_read_without_its_comments() {
        for content_type in [
            "text/plain; charset=us-ascii (Plain text)",
            "text/plain; charset=(Plain text) us-ascii",
            "text/plain; charset=\"us-ascii\" (Plain (nested) text)",
        ] {
            assert_eq!(
                charset_param(content_type).as_deref(),
                Some("us-ascii"),
                "{content_type}"
            );
        }
        assert_eq!(charset_param("text/plain; charset=(only a comment)"), None);
        let named = "text/plain; charset (source) = windows-1252";
        assert_eq!(charset_param(named).as_deref(), Some("windows-1252"));
        assert_eq!(
            with_charset_param(named, "UTF-8"),
            "text/plain; charset=UTF-8"
        );
        let commented = "text/plain; charset=(source; verified) windows-1252";
        assert_eq!(charset_param(commented).as_deref(), Some("windows-1252"));
        assert_eq!(
            with_charset_param("text/plain; name=x (a; b); charset=gbk", "UTF-8"),
            "text/plain; name=x (a; b); charset=UTF-8"
        );
    }

    #[test]
    fn shift_jis_user_defined_characters_are_written_back_as_read() {
        // Every character of the area reads back from the bytes written for it.
        for c in '\u{E000}'..='\u{E757}' {
            let bytes = user_defined(SHIFT_JIS, c).unwrap();
            let (text, malformed) = SHIFT_JIS.decode_without_bom_handling(&bytes);
            assert!(!malformed && text.chars().eq([c]), "{c:?} {bytes:02X?}");
        }
        let content = ContentData::new(Bytes::from_static(b"\xF0\x40 x\xF9\xFC"))
            .with_content_type("text/plain; charset=shift_jis");
        let (text, charset) = Charset::read(&content, None).unwrap();
        assert_eq!(text, "\u{E000} x\u{E757}");
        let out = charset.write(&text.replace('x', "y")).unwrap();
        assert_eq!(out.as_bytes(), b"\xF0\x40 y\xF9\xFC");
        assert_eq!(out.content_type(), Some("text/plain; charset=shift_jis"));
    }

    #[test]
    fn what_a_write_declares_reads_back_as_written() {
        // Bytes past ASCII under an ASCII label are windows-1252, and say so.
        let (_, charset) = read(b"caf\xE9", Some("text/plain; charset=us-ascii"));
        let out = charset.write("caf\u{e9}").unwrap();
        assert_eq!(out.content_type(), Some("text/plain; charset=windows-1252"));
        let (_, ascii) = read(b"cafe", Some("text/plain; charset=us-ascii"));
        let out = ascii.write("cafe").unwrap();
        assert_eq!(out.content_type(), Some("text/plain; charset=us-ascii"));
        // A guessed charset is declared where the content type declared none.
        let (_, guessed) = read(b"Gr\xFC\xDFe aus K\xF6ln", Some("text/plain"));
        assert_eq!(guessed.source(), CharsetSource::Guessed);
        let out = guessed.write("Gr\u{fc}\u{df}e").unwrap();
        assert_eq!(out.content_type(), Some("text/plain; charset=windows-1252"));
        // Text whose bytes would read as a byte-order mark is refused.
        let (_, latin) = read(b"x", Some("text/plain; charset=windows-1252"));
        assert!(latin.write("\u{ef}\u{bb}\u{bf}x").is_err());
    }

    #[test]
    fn utf16_with_no_byte_order_mark_is_big_endian() {
        let (text, charset) = read(b"\0A\0B", Some("text/plain; charset=utf-16"));
        assert_eq!(text, "AB");
        assert_eq!(charset.name(), "UTF-16BE");
    }

    #[test]
    fn big5_pairs_its_decoder_reads_are_written_back_as_read() {
        for bytes in [b"\x88\x62", b"\x88\x64", b"\x88\xA3", b"\x88\xA5"] {
            let (text, malformed) = BIG5.decode_without_bom_handling(bytes);
            assert!(!malformed);
            let mut chars = text.chars();
            let (base, mark) = (chars.next().unwrap(), chars.next().unwrap());
            assert_eq!(combined(BIG5, base, mark), Some(*bytes));
        }
        let content = ContentData::new(Bytes::from_static(b"\x88\x62 x"))
            .with_content_type("text/plain; charset=big5");
        let (text, charset) = Charset::read(&content, None).unwrap();
        let out = charset.write(&text.replace('x', "y")).unwrap();
        assert_eq!(out.as_bytes(), b"\x88\x62 y");
    }

    #[test]
    fn a_quoted_pair_in_a_charset_label_is_read() {
        let content_type = "text/plain; charset=\"utf\\-8\"";
        assert_eq!(charset_param(content_type).as_deref(), Some("utf-8"));
        let content = ContentData::new(Bytes::from_static("caf\u{e9}".as_bytes()))
            .with_content_type(content_type);
        assert_eq!(Charset::read(&content, None).unwrap().0, "caf\u{e9}");
    }

    #[test]
    fn ascii_labelled_bytes_past_ascii_are_kept() {
        let (text, charset) = read(b"caf\xE9", Some("text/plain; charset=us-ascii"));
        assert_eq!(text, "café");
        let out = charset.write(&text).unwrap();
        assert_eq!(out.as_bytes(), b"caf\xE9");
    }
}
