//! How redacted text is written back into a message.
//!
//! Header values (quoted strings, RFC 2047 encoded words, RFC 2231 parameters),
//! transfer-encoded bodies (base64, quoted-printable), and the check that an
//! address is one a reader accepts.

use std::borrow::Cow;
use std::iter;

use elide_core::{Error, Result};
use encodify::Fold;
use encodify::base64::{self as b64, MIME};
use encodify::hex::{PERCENT, decode_pair};
use encodify::rfc2047::{self, EncodedWord};

/// The longest line encoded words are folded to (RFC 2047 §2).
const WORD_LINE: usize = 76;

/// The longest line a base64 or quoted-printable body is written in.
const BODY_LINE: usize = 76;

/// The domain a stand-in address takes when the redaction left it none.
const REDACTED_DOMAIN: &str = "redacted.invalid";

/// The longest local part RFC 5321 allows.
const LOCAL_PART: usize = 64;

/// The longest domain label RFC 1035 allows.
const LABEL: usize = 63;

/// The longest line, its line break excluded, a body is sent as written in.
const SEVEN_BIT_LINE: usize = 998;

/// The characters a header line may hold, its line break aside (RFC 5322
/// §2.1.1).
pub(crate) const HEADER_LINE: usize = 998;

/// `byte` as two uppercase hex digits, as a `%` or quoted-printable escape
/// writes it.
fn hex(byte: u8) -> [u8; 2] {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    [
        DIGITS[usize::from(byte >> 4)],
        DIGITS[usize::from(byte & 0xF)],
    ]
}

/// The byte the two hex digits `digits` write, if they are two.
pub(crate) fn unhex(digits: &[u8]) -> Option<u8> {
    match *digits {
        [high, low] => decode_pair(high, low),
        _ => None,
    }
}

/// The most characters of a parameter's value, as written, in one section:
/// a longer value is continued in more.
const SECTION: usize = 64;

/// The line break a message is written with: CRLF as RFC 5322 has it, or the
/// bare LF of a message stored on a Unix system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineEnding {
    /// `\r\n`.
    Crlf,
    /// `\n`.
    Lf,
}

impl LineEnding {
    /// The line break `raw` uses: that of its first line.
    pub(crate) fn of(raw: &[u8]) -> Self {
        match raw.iter().position(|&b| b == b'\n') {
            Some(at) if at > 0 && raw[at - 1] == b'\r' => Self::Crlf,
            Some(_) => Self::Lf,
            None => Self::Crlf,
        }
    }

    /// The line break as text.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Crlf => "\r\n",
            Self::Lf => "\n",
        }
    }

    /// The line break's bytes.
    pub(crate) fn as_bytes(self) -> &'static [u8] {
        self.as_str().as_bytes()
    }
}

/// `text` with every control character but a tab replaced by a space, so it
/// cannot end a header line or smuggle a field in.
fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() && c != '\t' { ' ' } else { c })
        .collect()
}

/// `text` as encoded words (RFC 2047, UTF-8, base64), written from `column`
/// of its line (past the field's name) and folded with `le` so no line
/// passes [`WORD_LINE`] characters.
fn encoded_words(text: &str, column: usize, le: LineEnding) -> String {
    let separator = format!("{} ", le.as_str());
    let fold = Fold::new(WORD_LINE, separator.as_bytes(), 1);
    let mut out = String::with_capacity(text.len() * 2);
    let mut column = column;
    rfc2047::B.encode_words("UTF-8", text, &mut column, fold, &mut out);
    out
}

/// Whether `word` is an encoded word as a reader reads one (RFC 2047),
/// whatever its charset: a reader decodes it, or shows it as unreadable, but
/// not as written.
fn is_encoded_word(word: &[u8]) -> bool {
    EncodedWord::parse(word).is_some_and(|(_, len)| len == word.len())
}

/// Whether `text`, written whole, holds a word a reader would decode as an
/// encoded word, which ASCII written as it is must not.
pub(crate) fn holds_encoded_word(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .any(|word| is_encoded_word(word.as_bytes()))
}

/// Whether `text`, spliced among the text around it, could form an encoded
/// word with it: it opens one (`=?`) or closes one (`?=`).
pub(crate) fn may_form_encoded_word(text: &str) -> bool {
    text.contains("=?") || text.contains("?=")
}

/// Whether `written`, from `column` of its line, ends it within the
/// [`HEADER_LINE`] characters a header line may hold.
fn fits_line(written: &str, column: usize) -> bool {
    column + written.len() <= HEADER_LINE
}

/// `text` as an unstructured header value (a subject), from `column` of its
/// line: as written when it is ASCII that reads as itself and fits the line,
/// else as encoded words.
pub(crate) fn unstructured(text: &str, column: usize, le: LineEnding) -> String {
    let text = single_line(text);
    if text.is_ascii() && !holds_encoded_word(&text) && fits_line(&text, column) {
        text
    } else {
        encoded_words(&text, column, le)
    }
}

/// The characters a backslash quotes inside a quoted string.
pub(crate) const QUOTED_SPECIALS: &[char] = &['"', '\\'];

/// The characters a backslash quotes inside a comment.
pub(crate) const COMMENT_SPECIALS: &[char] = &['(', ')', '\\'];

/// `text` with a backslash before each of `specials` (a quoted pair).
pub(crate) fn backslashed(text: &str, specials: &[char]) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if specials.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `text` as an RFC 2231 extended value's characters, in UTF-8: each byte
/// but an attribute character as a `%` escape.
pub(crate) fn percent_encoded(text: &str) -> String {
    PERCENT.encode(text)
}

/// `text` as a display name, from `column` of its line: a quoted string when
/// it is ASCII that fits the line, else encoded words.
pub(crate) fn phrase(text: &str, column: usize, le: LineEnding) -> String {
    let text = single_line(text);
    let quoted = format!("\"{}\"", backslashed(&text, QUOTED_SPECIALS));
    if text.is_ascii() && fits_line(&quoted, column) {
        quoted
    } else {
        encoded_words(&text, column, le)
    }
}

/// `text` as a comment's text, inside its parentheses, from `column` of its
/// line: escaped when it is ASCII that reads as itself and fits the line,
/// else as encoded words.
pub(crate) fn comment(text: &str, column: usize, le: LineEnding) -> String {
    let text = single_line(text);
    let escaped = backslashed(&text, COMMENT_SPECIALS);
    if text.is_ascii() && !holds_encoded_word(&text) && fits_line(&escaped, column) {
        escaped
    } else {
        encoded_words(&text, column, le)
    }
}

/// The parameter `naming` with `value` (a filename), from `column` of its
/// line: quoted when it is ASCII that reads as itself, else in RFC 2231's
/// extended form: a reader decodes an encoded word in a quoted value, but not
/// in an extended one.
///
/// A value longer than [`SECTION`] characters as written is continued in
/// numbered sections (RFC 2231 §3), one a line, each holding whole
/// characters, so no line nears the limit on a header line's length. When
/// its first line would not fit the rest of the line it starts on, it starts
/// on a line of its own.
///
/// It takes no form another parameter of its name in its field is written
/// in: two read as one name, a reader would read them together or take
/// either. Nor does it take a form it would not fit in: written whole, a
/// value must fit a line of its own.
///
/// # Errors
///
/// [`Redaction`](elide_core::ErrorKind::Redaction) if no form left to it
/// fits the value.
pub(crate) fn parameter(
    naming: &Naming<'_>,
    value: &str,
    column: usize,
    le: LineEnding,
) -> Result<String> {
    let name = naming.name;
    let value = single_line(value);
    let quotable = value.is_ascii() && !holds_encoded_word(&value);
    let mut natural_quoted = quotable;
    let mut sections = split(&value, natural_quoted);
    // Split, quoted text can open an encoded word at a section's start,
    // which a reader would decode: then it is written extended instead.
    if natural_quoted && sections.iter().any(|section| holds_encoded_word(section)) {
        natural_quoted = false;
        sections = split(&value, natural_quoted);
    }
    let natural = match (sections.as_slice(), natural_quoted) {
        ([_], true) => Form::Plain,
        ([_], false) => Form::Extended,
        _ => Form::Continued,
    };
    let written = |form: Form| {
        // Continued in place of another form, it is written extended.
        let quoted = match form {
            Form::Plain => true,
            Form::Extended => false,
            Form::Continued => natural == Form::Continued && natural_quoted,
        };
        let sections = if quoted == natural_quoted {
            sections.clone()
        } else {
            split(&value, quoted)
        };
        let charset = if quoted { "" } else { "utf-8''" };
        let assigned = |section: &str| {
            if quoted {
                format!("=\"{section}\"")
            } else {
                format!("*={section}")
            }
        };
        match form {
            Form::Plain | Form::Extended => {
                format!(
                    "{name}{}",
                    assigned(&format!("{charset}{}", sections.concat()))
                )
            }
            Form::Continued => sections
                .iter()
                .enumerate()
                .map(|(at, section)| {
                    let charset = if at == 0 { charset } else { "" };
                    format!("{name}*{at}{}", assigned(&format!("{charset}{section}")))
                })
                .collect::<Vec<_>>()
                .join(&format!(";{} ", le.as_str())),
        }
    };
    // Its first line, and the `;` that may follow it, ends its line from
    // `column`.
    let fits = |text: &str, from: usize| {
        let first = text.split(le.as_str()).next().unwrap_or(text);
        fits_line(first, from + 1)
    };
    let text = [natural, Form::Extended, Form::Plain, Form::Continued]
        .into_iter()
        .filter(|&form| !naming.taken.contains(&form) && (form != Form::Plain || quotable))
        .map(written)
        // Written whole, from the space after a fold.
        .find(|text| fits(text, 1))
        .ok_or_else(|| {
            Error::redaction(format!(
                "a redaction would write a `{name}` parameter too long for any form the others \
                 of its name leave it"
            ))
        })?;
    Ok(if fits(&text, column) {
        text
    } else {
        format!("{} {text}", le.as_str())
    })
}

/// How a parameter is written: `name=`, `name*=`, or in sections
/// `name*0=`, `name*1*=` (RFC 2231).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Form {
    /// `name=value`.
    Plain,
    /// `name*=charset'language'value`.
    Extended,
    /// `name*0=…; name*1=…`.
    Continued,
}

/// A parameter naming the part to be written: its name, and the forms other
/// parameters of that name in its field are written in.
pub(crate) struct Naming<'a> {
    /// The parameter's name.
    pub(crate) name: &'a str,
    /// The forms it must not take.
    pub(crate) taken: &'a [Form],
}

/// `value` as written in a parameter, quoted or percent-encoded, in
/// sections of at most [`SECTION`] characters, each holding whole
/// characters.
fn split(value: &str, quoted: bool) -> Vec<String> {
    let mut sections = vec![String::new()];
    let mut buf = [0; 4];
    for c in value.chars() {
        let c = c.encode_utf8(&mut buf);
        let piece = if quoted {
            backslashed(c, QUOTED_SPECIALS)
        } else {
            percent_encoded(c)
        };
        if let Some(last) = sections.last_mut()
            && (last.is_empty() || last.len() + piece.len() <= SECTION)
        {
            last.push_str(&piece);
        } else {
            sections.push(piece);
        }
    }
    sections
}

/// Whether `c` may stand in an atom (RFC 5322 `atext`).
pub(crate) fn is_atext(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

/// Whether `address` is an address a reader accepts as written: a local part
/// of at most [`LOCAL_PART`] bytes, a dot-atom or a quoted string (`"Jane
/// Doe"`), then `@` and a domain or a domain literal (`[192.0.2.1]`).
pub(crate) fn is_address(address: &str) -> bool {
    split_at_sign(address).is_some_and(|(local, domain)| {
        local.len() <= LOCAL_PART
            && (is_dotted(local, is_atext) || is_quoted(local))
            && (is_domain(domain) || is_literal(domain))
    })
}

/// `value`, written where an address stands, as one: as it is when it is
/// one, else the [stand-in](stand_in) it derives.
pub(crate) fn as_address(value: &str) -> Cow<'_, str> {
    if is_address(value) {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(stand_in(value))
    }
}

/// Whether `id` is a message identifier a reader accepts as written (RFC 5322
/// §3.6.4): a dot-atom, `@`, and a dot-atom or a domain literal. Unlike an
/// address, its left side is never quoted.
pub(crate) fn is_message_id(id: &str) -> bool {
    split_at_sign(id).is_some_and(|(left, right)| {
        is_dotted(left, is_atext) && (is_dotted(right, is_atext) || is_literal(right))
    })
}

/// `text` split at the `@` before its right side. A domain literal may hold an
/// `@` of its own but never a `[`, so a right side ending in `]` is taken from
/// the last `[`, and the `@` must stand just before it.
fn split_at_sign(text: &str) -> Option<(&str, &str)> {
    if text.ends_with(']')
        && let Some(open) = text.rfind('[')
    {
        return text[..open]
            .strip_suffix('@')
            .map(|left| (left, &text[open..]));
    }
    text.rsplit_once('@')
}

/// Whether `text` is a quoted string of printable ASCII and space, its quote
/// and backslash each escaped.
fn is_quoted(text: &str) -> bool {
    let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else {
        return false;
    };
    let printable = |c: char| c == ' ' || c.is_ascii_graphic();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        let readable = match c {
            '\\' => chars.next().is_some_and(printable),
            '"' => false,
            c => printable(c),
        };
        if !readable {
            return false;
        }
    }
    true
}

/// Whether `text` is a domain literal: printable ASCII but brackets and
/// backslash, in brackets.
fn is_literal(text: &str) -> bool {
    text.strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .is_some_and(|inner| {
            !inner.is_empty()
                && inner
                    .chars()
                    .all(|c| c.is_ascii_graphic() && !matches!(c, '[' | ']' | '\\'))
        })
}

/// Whether `domain` is labels of letters, digits, and hyphens, each of at
/// most [`LABEL`] bytes and none starting or ending with a hyphen.
fn is_domain(domain: &str) -> bool {
    is_dotted(domain, |c| c.is_ascii_alphanumeric() || c == '-')
        && domain
            .split('.')
            .all(|label| label.len() <= LABEL && !label.starts_with('-') && !label.ends_with('-'))
}

/// Whether `text` is non-empty runs of characters `allowed` takes, joined by
/// single dots.
fn is_dotted(text: &str, allowed: fn(char) -> bool) -> bool {
    !text.is_empty()
        && text
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(allowed))
}

/// The address written where a redaction left `text` (no address) in an
/// address's place: `text`'s local part made a dot-atom, at its domain if that
/// is one, else at `redacted.invalid`, which no mail system routes. It is
/// derived from `text` alone, so it is as consistent as the operator that
/// wrote `text`: `[EMAIL_ADDRESS]` becomes `EMAIL_ADDRESS@redacted.invalid`
/// wherever it is written.
pub(crate) fn stand_in(text: &str) -> String {
    let (local, domain) = match text.rsplit_once('@') {
        Some((local, domain)) => (local, Some(domain)),
        None => (text, None),
    };
    let mut local = dot_atom(local);
    if local.is_empty() {
        local.push_str("redacted");
    }
    let domain = domain
        .filter(|domain| is_domain(domain))
        .unwrap_or(REDACTED_DOMAIN);
    format!("{local}@{domain}")
}

/// `text` as a dot-atom: each run of characters no atom holds a dot, none at
/// either end, within [`LOCAL_PART`] characters.
fn dot_atom(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_atext(c) {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('.') {
            out.push('.');
        }
    }
    out.truncate(LOCAL_PART);
    out.trim_end_matches('.').to_owned()
}

/// Whether `body` can be sent as written under `7bit`: ASCII, no NUL or bare
/// carriage return, in lines of at most [`SEVEN_BIT_LINE`] characters.
pub(crate) fn is_seven_bit(body: &[u8]) -> bool {
    Octets::of(body) == Octets::SevenBit
}

/// What a body sent as written holds, and so the identity transfer encoding
/// that declares it (RFC 2045 §2.7–2.9), in order of what each allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Octets {
    /// ASCII, no NUL or bare carriage return, in lines of at most
    /// [`SEVEN_BIT_LINE`] characters.
    SevenBit,
    /// As `7bit`, but any byte other than NUL.
    EightBit,
    /// Any bytes at all.
    Binary,
}

impl Octets {
    /// The least that `body` holds.
    pub(crate) fn of(body: &[u8]) -> Self {
        let mut least = Self::SevenBit;
        for line in lines(body) {
            if line.len() > SEVEN_BIT_LINE || line.iter().any(|&b| b == 0 || b == b'\r') {
                return Self::Binary;
            }
            if !line.is_ascii() {
                least = Self::EightBit;
            }
        }
        least
    }

    /// The transfer encoding that declares it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::SevenBit => "7bit",
            Self::EightBit => "8bit",
            Self::Binary => "binary",
        }
    }
}

/// The lines of `body`, each without its line break: a line feed, and a
/// carriage return only where one comes before it. A carriage return
/// anywhere else is the line's own.
fn lines(body: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut lines = body.split(|&b| b == b'\n').peekable();
    iter::from_fn(move || {
        let line = lines.next()?;
        Some(match lines.peek() {
            Some(_) => line.strip_suffix(b"\r").unwrap_or(line),
            None => line,
        })
    })
}

/// Whether a line of `body` opens with `--`, as a multipart delimiter does.
pub(crate) fn opens_dashes(body: &[u8]) -> bool {
    lines(body).any(|line| line.starts_with(b"--"))
}

/// Whether a line of `body` opens with the delimiter of a multipart whose
/// boundary is one of `boundaries` (RFC 2046 §5.1.1), so would end the part
/// `body` is written in.
pub(crate) fn opens_delimiter<'b>(
    body: &[u8],
    mut boundaries: impl Iterator<Item = &'b str>,
) -> bool {
    boundaries.any(|boundary| {
        lines(body).any(|line| {
            line.strip_prefix(b"--")
                .is_some_and(|rest| rest.starts_with(boundary.as_bytes()))
        })
    })
}

/// `body` with its line breaks written as `le`.
pub(crate) fn with_line_ending(body: &[u8], le: LineEnding) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + body.len() / 32);
    for (i, line) in lines(body).enumerate() {
        if i > 0 {
            out.extend_from_slice(le.as_bytes());
        }
        out.extend_from_slice(line);
    }
    out
}

/// `body` in base64, in lines of [`BODY_LINE`] characters each ending with `le`.
pub(crate) fn base64(body: &[u8], le: LineEnding) -> Vec<u8> {
    let ending = match le {
        LineEnding::Crlf => b64::LineEnding::CrLf,
        LineEnding::Lf => b64::LineEnding::Lf,
    };
    MIME.wrapped(BODY_LINE, ending).encode(body).into_bytes()
}

/// `text` in quoted-printable: each of its lines encoded, with soft breaks
/// keeping every line within [`BODY_LINE`] characters, and its line breaks
/// written as `le`.
pub(crate) fn quoted_printable(text: &[u8], le: LineEnding) -> Vec<u8> {
    quoted_printable_lines(lines(text), text.len(), le)
}

/// `bytes` in quoted-printable, each of them as it is once decoded: only
/// `le` is written as a line break, and any other carriage return or line
/// feed escaped, as a reader decodes a line break as it is written.
pub(crate) fn quoted_printable_exact(bytes: &[u8], le: LineEnding) -> Vec<u8> {
    let le_bytes = le.as_bytes();
    let mut rest = Some(bytes);
    let lines = iter::from_fn(move || {
        let line = rest?;
        match line.windows(le_bytes.len()).position(|w| w == le_bytes) {
            Some(at) => {
                rest = Some(&line[at + le_bytes.len()..]);
                Some(&line[..at])
            }
            None => rest.take(),
        }
    });
    quoted_printable_lines(lines, bytes.len(), le)
}

/// `lines` in quoted-printable, joined by `le`; `len` is their bytes'.
fn quoted_printable_lines<'a>(
    lines: impl Iterator<Item = &'a [u8]>,
    len: usize,
    le: LineEnding,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + len / 8);
    for (i, line) in lines.enumerate() {
        if i > 0 {
            out.extend_from_slice(le.as_bytes());
        }
        let mut width = 0;
        for (j, &byte) in line.iter().enumerate() {
            // Whitespace ending a line would be lost in transport.
            let mut literal = if byte == b' ' || byte == b'\t' {
                j + 1 != line.len()
            } else {
                (b'!'..=b'~').contains(&byte) && byte != b'='
            };
            // A soft break leaves room for its own `=`.
            if width + if literal { 1 } else { 3 } > BODY_LINE - 1 {
                out.push(b'=');
                out.extend_from_slice(le.as_bytes());
                width = 0;
            }
            // A line opening `--`, after a soft break too, could read as a
            // multipart delimiter.
            if width == 0 && byte == b'-' && line.get(j + 1) == Some(&b'-') {
                literal = false;
            }
            if literal {
                out.push(byte);
                width += 1;
            } else {
                out.push(b'=');
                out.extend_from_slice(&hex(byte));
                width += 3;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A filename no other parameter of its name stands beside.
    const FILENAME: Naming<'static> = Naming {
        name: "filename",
        taken: &[],
    };

    #[test]
    fn line_ending_follows_the_first_line() {
        assert_eq!(LineEnding::of(b"a: b\r\nc"), LineEnding::Crlf);
        assert_eq!(LineEnding::of(b"a: b\nc"), LineEnding::Lf);
    }

    #[test]
    fn phrase_quotes_ascii_and_encodes_the_rest() {
        assert_eq!(
            phrase("Smith, \"J\"", 0, LineEnding::Crlf),
            "\"Smith, \\\"J\\\"\""
        );
        assert_eq!(phrase("Jöe", 0, LineEnding::Crlf), "=?UTF-8?B?SsO2ZQ==?=");
    }

    #[test]
    fn long_text_folds_into_several_words() {
        let text = "é".repeat(40);
        let words = unstructured(&text, 0, LineEnding::Lf);
        assert_eq!(words.matches("=?UTF-8?B?").count(), 2);
        assert!(words.split("\n ").all(|word| word.len() <= 75));
    }

    #[test]
    fn controls_cannot_break_a_header_line() {
        assert_eq!(
            unstructured("a\r\nBcc: x", 0, LineEnding::Crlf),
            "a  Bcc: x"
        );
    }

    #[test]
    fn parameter_extends_non_ascii() {
        assert_eq!(
            parameter(&FILENAME, "a \"b\".pdf", 1, LineEnding::Crlf).unwrap(),
            "filename=\"a \\\"b\\\".pdf\""
        );
        assert_eq!(
            parameter(&FILENAME, "é.pdf", 1, LineEnding::Crlf).unwrap(),
            "filename*=utf-8''%C3%A9.pdf"
        );
        // Quoted, a reader would decode it.
        assert_eq!(
            parameter(&FILENAME, "=?UTF-8?B?SmFuZQ==?=", 1, LineEnding::Crlf).unwrap(),
            "filename*=utf-8''%3D%3FUTF-8%3FB%3FSmFuZQ%3D%3D%3F%3D"
        );
        // A long value is continued, an escape never split from its
        // character.
        let long = "a\"".repeat(30);
        assert_eq!(
            parameter(&FILENAME, &long, 1, LineEnding::Lf).unwrap(),
            format!(
                "filename*0=\"{}a\";\n filename*1=\"{}\\\"\"",
                "a\\\"".repeat(21),
                "\\\"a".repeat(8)
            )
        );
    }

    #[test]
    fn a_parameter_left_only_its_plain_form_is_measured_as_written() {
        let plain_only = Naming {
            name: "filename",
            taken: &[Form::Extended, Form::Continued],
        };
        // ` filename="…"` and its `;`: 993 characters, within a line.
        let fits = "a".repeat(980);
        assert_eq!(
            parameter(&plain_only, &fits, 1, LineEnding::Crlf).unwrap(),
            format!("filename=\"{fits}\"")
        );
        let over = "a".repeat(986);
        assert!(parameter(&plain_only, &over, 1, LineEnding::Crlf).is_err());
    }

    #[test]
    fn a_parameter_continued_in_place_of_another_form_is_extended() {
        let continued_only = Naming {
            name: "filename",
            taken: &[Form::Plain, Form::Extended],
        };
        assert_eq!(
            parameter(&continued_only, "a.pdf", 1, LineEnding::Crlf).unwrap(),
            "filename*0*=utf-8''a.pdf"
        );
    }

    #[test]
    fn a_parameter_past_the_rest_of_its_line_starts_a_line_of_its_own() {
        let name = "a".repeat(40);
        assert_eq!(
            parameter(&FILENAME, &name, 900, LineEnding::Crlf).unwrap(),
            format!("filename=\"{name}\"")
        );
        assert_eq!(
            parameter(&FILENAME, &name, 950, LineEnding::Crlf).unwrap(),
            format!("\r\n filename=\"{name}\"")
        );
    }

    #[test]
    fn message_id_check() {
        assert!(is_message_id("1.2@mail.example.com"));
        assert!(is_message_id("abc@[192.0.2.1]"));
        // A domain literal's own `@` is not the separator.
        assert!(is_message_id("abc@[a@b]"));
        // Unlike an address, the left side is never quoted.
        assert!(!is_message_id("\"a@b\"@example.org"));
        assert!(!is_message_id("abc@"));
    }

    #[test]
    fn address_check() {
        assert!(is_address("jane.doe+tag@mail.example.com"));
        assert!(!is_address("[EMAIL_ADDRESS]"));
        assert!(!is_address("jane@"));
        assert!(!is_address("ja ne@example.com"));
        assert!(!is_address("jane@exa_mple.com"));
        assert!(!is_address("jane@-example.org"));
        assert!(!is_address("jane@example-.org"));
        assert!(is_address("jane@ex-ample.org"));
        assert!(is_address(&format!("{}@example.org", "a".repeat(64))));
        assert!(!is_address(&format!("{}@example.org", "a".repeat(65))));
        // A quoted local part and a domain literal are addresses too.
        assert!(is_address("\"Jane Doe\"@example.org"));
        assert!(is_address("\"a\\\"b\"@example.org"));
        assert!(is_address("user@[192.0.2.1]"));
        assert!(is_address("user@[IPv6:2001:db8::1]"));
        assert!(!is_address("\"a\"b\"@example.org"));
        assert!(!is_address("user@[]"));
        assert!(!is_address("[EMAIL_ADDRESS]@[x]"));
        // A domain literal's own `@` is not the separator.
        assert!(is_address("user@[a@b]"));
        assert!(is_address("\"a@b\"@example.org"));
        assert!(!is_address("user@x[a@b]"));
        assert!(is_address(&format!("jane@{}.org", "a".repeat(63))));
        assert!(!is_address(&format!("jane@{}.org", "a".repeat(64))));
    }

    #[test]
    fn stand_in_follows_the_replacement() {
        assert_eq!(
            stand_in("[EMAIL_ADDRESS]"),
            "EMAIL_ADDRESS@redacted.invalid"
        );
        assert_eq!(stand_in("tok ab12"), "tok.ab12@redacted.invalid");
        assert_eq!(stand_in("[NAME]@example.com"), "NAME@example.com");
        assert_eq!(stand_in("jane@[DOMAIN]"), "jane@redacted.invalid");
        assert_eq!(stand_in("[USER]@-example.org"), "USER@redacted.invalid");
        let long = format!("[USER]@{}.org", "a".repeat(64));
        assert_eq!(stand_in(&long), "USER@redacted.invalid");
        assert_eq!(stand_in(""), "redacted@redacted.invalid");
        assert_eq!(stand_in("Zoë"), "Zo@redacted.invalid");
        assert!(stand_in(&"a".repeat(100)).starts_with(&format!("{}@", "a".repeat(64))));
        for text in ["[EMAIL_ADDRESS]", "a..b", ".x.", "", "[]@[]"] {
            assert!(is_address(&stand_in(text)), "{text}");
        }
    }

    #[test]
    fn seven_bit_and_line_endings() {
        assert!(is_seven_bit(b"a\r\nb\x1b"));
        assert!(!is_seven_bit(b"caf\xe9"));
        assert!(!is_seven_bit(&[b'a'; 999]));
        assert_eq!(
            with_line_ending(b"a\nb\r\nc", LineEnding::Crlf),
            b"a\r\nb\r\nc"
        );
    }

    #[test]
    fn quoted_printable_escapes_and_soft_breaks() {
        let out = quoted_printable("caf\u{e9} = x \nline".as_bytes(), LineEnding::Crlf);
        assert_eq!(out, b"caf=C3=A9 =3D x=20\r\nline");
        let long = quoted_printable(&[b'a'; 100], LineEnding::Lf);
        assert!(
            long.split(|&b| b == b'\n')
                .all(|line| line.len() <= BODY_LINE)
        );
    }

    #[test]
    fn exact_quoted_printable_breaks_lines_only_at_its_line_ending() {
        assert_eq!(
            quoted_printable_exact(b"a\r\nb\nc\r", LineEnding::Crlf),
            b"a\r\nb=0Ac=0D"
        );
        assert_eq!(
            quoted_printable_exact(b"a\r\nb\n--c", LineEnding::Lf),
            b"a=0D\nb\n=2D-c"
        );
    }

    #[test]
    fn quoted_printable_never_opens_a_line_with_dashes() {
        let out = quoted_printable(b"a\n--b\n- c", LineEnding::Lf);
        assert_eq!(out, b"a\n=2D-b\n- c");
        assert!(opens_dashes(b"x\r\n--b"));
        assert!(!opens_dashes(b"x - -"));
    }

    #[test]
    fn dashes_after_a_soft_break_are_escaped() {
        let mut line = vec![b'a'; 75];
        line.extend_from_slice(b"--part--");
        let out = quoted_printable(&line, LineEnding::Lf);
        assert!(
            !out.split(|&b| b == b'\n').any(|l| l.starts_with(b"--")),
            "{}",
            String::from_utf8_lossy(&out)
        );
    }

    #[test]
    fn a_bare_carriage_return_is_kept() {
        assert!(!is_seven_bit(b"x\r"));
        assert!(is_seven_bit(b"x\r\n"));
        assert_eq!(with_line_ending(b"a\r\nb\r", LineEnding::Lf), b"a\nb\r");
        assert_eq!(quoted_printable(b"x\r", LineEnding::Crlf), b"x=0D");
    }

    #[test]
    fn ascii_that_reads_as_an_encoded_word_is_encoded() {
        let literal = "=?UTF-8?B?SmFuZQ==?=";
        assert_ne!(unstructured(literal, 0, LineEnding::Crlf), literal);
        assert!(!comment(literal, 0, LineEnding::Crlf).contains(literal));
        assert_eq!(unstructured("a =? b", 0, LineEnding::Crlf), "a =? b");
    }

    #[test]
    fn base64_wraps() {
        let out = base64(&[0; 100], LineEnding::Lf);
        assert!(
            out.split(|&b| b == b'\n')
                .all(|line| line.len() <= BODY_LINE)
        );
    }
}
