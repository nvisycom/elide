//! [`Charset`]: how a text format's bytes are read as text and written back.
//!
//! Its text is written back as bytes in the same charset. A text format (plain
//! text, CSV, JSON, HTML, XML) works on UTF-8 text, but its content may be in
//! any charset. Read finds which: a byte-order mark, the `charset` its content
//! type declares, the declaration the document makes of itself (an HTML
//! `<meta charset>`, an XML declaration), UTF-8 when the bytes are valid UTF-8,
//! and else a guess from the bytes. Write puts the text back in that charset,
//! the byte-order mark included, so a document comes out in the charset it came
//! in, its own declaration still true.
//!
//! A redaction can write a character the charset lacks. A format escapes it
//! where it lands, asking [`Charset::has`]: markup writes a character
//! reference, JSON a `\u` escape. Text still holding one (plain text, which has
//! no escape) is written in UTF-8 only when it came with a content type, which
//! can then declare the new charset.

use std::borrow::Cow;
use std::collections::HashMap;
use std::result::Result as StdResult;

use bytes::Bytes;
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use elide_core::audit::AuditHash;
use elide_core::modality::text::TextReplacement;
use elide_core::{Error, Result};
use encoding_rs::{Encoding, UTF_8, UTF_8_INIT, UTF_16BE, UTF_16LE, WINDOWS_1252};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

pub use self::mime::charset_param;
use self::mime::with_charset_param;
use self::table::{Piece, ReadOnly, writes};
use super::ContentData;

mod mime;
#[cfg(feature = "extract")]
mod offsets;
mod table;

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

/// The charset of a text format's content: how it was read, and how its text is
/// written back.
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
    /// The content type the content was declared with, if any: written back as
    /// declared, or declaring UTF-8 when the text moved to it.
    content_type: Option<String>,
}

/// How a [`Charset`] was found.
// Explicit discriminants: a value is digested as its discriminant, so these
// values are part of the hash format. Append new variants with the next value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, AuditHash)]
#[repr(u8)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(description = "How a text part's charset was found.")
)]
pub enum CharsetSource {
    /// The content's byte-order mark.
    ByteOrderMark = 0,
    /// The `charset` its content type declares.
    ContentType = 1,
    /// The declaration the document makes of itself.
    Document = 2,
    /// Nothing declared it, and the bytes are valid UTF-8.
    Utf8 = 3,
    /// Nothing declared it, and the bytes are not UTF-8: guessed from them.
    Guessed = 4,
}

impl Charset {
    /// UTF-8, declared by nothing.
    #[must_use]
    pub fn utf8() -> &'static Self {
        static UTF8: Charset = Charset {
            encoding: &UTF_8_INIT,
            ascii: false,
            bom: false,
            source: CharsetSource::Utf8,
            content_type: None,
        };
        &UTF8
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
        let label = declared.and_then(charset_param);
        let (mut charset, body) = if let Some((encoding, len)) = Encoding::for_bom(bytes) {
            let charset = Self {
                bom: true,
                ..Self::of(encoding, false, CharsetSource::ByteOrderMark)
            };
            (charset, &bytes[len..])
        } else if let Some(label) = &label {
            (
                Self::labelled(label, bytes, CharsetSource::ContentType)?,
                bytes,
            )
        } else if let Some(label) = in_document {
            (
                Self::labelled(label, bytes, CharsetSource::Document)?,
                bytes,
            )
        } else if str::from_utf8(bytes).is_ok() {
            (Self::utf8().clone(), bytes)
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
        // A content type whose `charset` does not name what the content was
        // read in (a byte-order mark outranks it; bytes past ASCII under an
        // ASCII label are windows-1252) is made to.
        charset.content_type = declared.map(|declared| match &label {
            Some(label) if !charset.is_named(label) => {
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
        let (encoding, ascii) = encoding_for(label).ok_or_else(|| {
            Error::capability_unavailable(format!("charset `{}` cannot be read", label.trim()))
        })?;
        // Bytes past ASCII under an ASCII label are read as the superset the
        // label is taken for, and so written back.
        Ok(Self::of(encoding, ascii && bytes.is_ascii(), source))
    }

    /// Whether `label` names a charset [`read`] decodes, so a declaration of it
    /// is one to follow.
    ///
    /// [`read`]: Self::read
    #[must_use]
    pub fn reads(label: &str) -> bool {
        encoding_for(label).is_some()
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

    /// Whether the text was read after a byte-order mark, which is written back
    /// before it and outranks any charset it declares.
    #[must_use]
    pub fn has_bom(&self) -> bool {
        self.bom
    }

    /// Whether `label` names this charset, so a declaration of it agrees with
    /// how the text is written. An ASCII label names it only while the text is
    /// ASCII: bytes past it are windows-1252, which a strict reader of the
    /// label does not read.
    #[must_use]
    pub fn is_named(&self, label: &str) -> bool {
        if is_ascii_label(label) {
            return self.ascii;
        }
        names(label, self.encoding)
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
        self.encoding == UTF_8 || is_utf16(self.encoding) || writes(self.encoding, c)
    }

    /// `text` with each cover mark ([`TextReplacement::MARK`]) drawn as `#`
    /// when this charset lacks it, for a format that has no escape for it
    /// (plain text, a markup comment). It is for text a redaction wrote: one
    /// the source spelled as an escape is no cover's.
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
    /// escape) is written in UTF-8 instead when the content came with a content
    /// type, which the output's then declares UTF-8 in.
    ///
    /// # Errors
    ///
    /// [`Redaction`] for a character the charset lacks when the content came
    /// with no content type, as nothing could tell a reader the charset
    /// changed; and, the charset guessed, for text a reader would not guess
    /// back.
    ///
    /// [`Redaction`]: elide_core::ErrorKind::Redaction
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
        // A guessed charset is guessed again from what is written, which no
        // content type is there to settle: a redaction can leave bytes a
        // reader takes for UTF-8, or guesses another charset from.
        if self.content_type.is_none()
            && self.source == CharsetSource::Guessed
            && !Self::read(&content, None).is_ok_and(|(read, _)| read == text)
        {
            return Err(Error::redaction(format!(
                "the redacted text would not be read back in {}, and no content type can \
                 declare it",
                self.name()
            )));
        }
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
                        !self.has(c)
                    } else {
                        !*checked.entry(c).or_insert_with(|| self.has(c))
                    }
                };
                let pieces = match ReadOnly::of(encoding) {
                    Some(table) => table.pieces(text),
                    None => vec![Piece::Encoded(text)],
                };
                for piece in pieces {
                    match piece {
                        Piece::Encoded(run) => {
                            if let Some(c) = run.chars().find(|&c| lacks(c)) {
                                return Err(c);
                            }
                            out.extend_from_slice(&encoding.encode(run).0);
                        }
                        Piece::Read(bytes) => out.extend_from_slice(bytes),
                    }
                }
            }
        }
        Ok(out)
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
/// control but tab, the line breaks, form feed, and the escape ISO-2022 shifts
/// with), so is not text to guess a charset for.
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

/// The encoding `label` names, and whether it names US-ASCII (read as
/// windows-1252, the superset the Encoding Standard takes it for); `None` for a
/// label no decoder reads.
///
/// `UTF-16` alone is big-endian (RFC 2781 §4.3), where the Encoding Standard
/// takes it for little-endian: a byte-order mark, read before any label, tells
/// the two apart.
fn encoding_for(label: &str) -> Option<(&'static Encoding, bool)> {
    let label = label.trim();
    if is_ascii_label(label) {
        return Some((WINDOWS_1252, true));
    }
    if label.eq_ignore_ascii_case("utf-16") {
        return Some((UTF_16BE, false));
    }
    Encoding::for_label(label.as_bytes())
        .filter(|&encoding| encoding.output_encoding() == encoding || is_utf16(encoding))
        .map(|encoding| (encoding, false))
}

/// Whether `label` names US-ASCII, which the Encoding Standard reads as
/// windows-1252.
fn is_ascii_label(label: &str) -> bool {
    let label = label.trim();
    ASCII_LABELS
        .iter()
        .any(|ascii| ascii.eq_ignore_ascii_case(label))
}

/// Whether the charset `label` names `encoding`: `UTF-16` alone names either
/// byte order, which a byte-order mark tells apart (RFC 2781).
fn names(label: &str, encoding: &'static Encoding) -> bool {
    let label = label.trim();
    Encoding::for_label(label.as_bytes()) == Some(encoding)
        || (label.eq_ignore_ascii_case("utf-16") && is_utf16(encoding))
}

#[cfg(test)]
mod tests {
    use encoding_rs::{BIG5, EUC_JP, SHIFT_JIS};

    use super::table::text_round_trips;
    use super::*;

    fn read(bytes: &'static [u8], content_type: Option<&'static str>) -> (String, Charset) {
        let mut content = ContentData::new(Bytes::from_static(bytes));
        if let Some(content_type) = content_type {
            content = content.with_content_type(content_type);
        }
        Charset::read(&content, None).unwrap()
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

    /// Written undeclared, a guessed charset is guessed again: what would not
    /// be read back as written is refused, and what would is written.
    #[test]
    fn a_guessed_charset_writes_only_what_is_guessed_back() {
        let (text, guessed) = read(b"Gr\xFC\xDFe aus K\xF6ln", None);
        assert_eq!(
            guessed.write(&text).unwrap().as_bytes(),
            b"Gr\xFC\xDFe aus K\xF6ln"
        );
        assert_eq!(
            guessed.write("Gr[X] aus K[X]").unwrap().as_bytes(),
            b"Gr[X] aus K[X]"
        );
        // Windows-1252 writes `Ã©` as the bytes UTF-8 reads as `é`.
        assert!(guessed.write("Gr\u{c3}\u{a9}e").is_err());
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
        let equals = "text/plain; charset (source=mail) = windows-1252";
        assert_eq!(charset_param(equals).as_deref(), Some("windows-1252"));
        assert_eq!(
            with_charset_param(equals, "UTF-8"),
            "text/plain; charset=UTF-8"
        );
        let commented = "text/plain; charset=(source; verified) windows-1252";
        assert_eq!(charset_param(commented).as_deref(), Some("windows-1252"));
        assert_eq!(
            with_charset_param("text/plain; name=x (a; b); charset=gbk", "UTF-8"),
            "text/plain; name=x (a; b); charset=UTF-8"
        );
    }

    /// `bytes`, read in the charset `label` names, written back as read with a
    /// change beside them.
    fn written_back(label: &str, bytes: &'static [u8]) {
        let content = ContentData::new(Bytes::from_static(bytes))
            .with_content_type(format!("text/plain; charset={label}"));
        let (text, charset) = Charset::read(&content, None).unwrap();
        let out = charset.write(&format!("{text} y")).unwrap();
        assert_eq!(out.as_bytes(), [bytes, b" y"].concat(), "{label}");
        assert_eq!(out.content_type(), content.content_type(), "{label}");
    }

    #[test]
    fn what_only_a_decoder_reads_is_written_back_as_read() {
        // Shift_JIS's user-defined area, every character of it.
        let table = ReadOnly::of(SHIFT_JIS).unwrap();
        for c in '\u{E000}'..='\u{E757}' {
            let bytes = &table.singles[&c];
            let (text, malformed) = SHIFT_JIS.decode_without_bom_handling(bytes);
            assert!(!malformed && text.chars().eq([c]), "{c:?}");
        }
        written_back("shift_jis", b"\xF0\x40\xF9\xFC");
        // Big5's HKSCS characters, and the pairs it reads a letter and a
        // combining mark as.
        for (encoding, bytes) in [
            (BIG5, b"\x87\x40".as_slice()),
            (BIG5, b"\x88\x62"),
            (EUC_JP, b"\x8F\xB0\xA1"),
        ] {
            let text = encoding.decode_without_bom_handling(bytes).0;
            assert!(!text_round_trips(encoding, &text), "{text:?} round-trips");
            let pieces = ReadOnly::of(encoding).unwrap().pieces(&text);
            assert!(
                matches!(pieces[..], [Piece::Read(read)] if read == bytes),
                "{text:?}"
            );
        }
        written_back("big5", b"\x87\x40\x88\x62\x88\x64\x88\xA3\x88\xA5");
        // EUC-JP's JIS X 0212.
        written_back("euc-jp", b"\x8F\xB0\xA1");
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
