//! [`SpanKind`]: where a value is written, and how it is escaped there.
//!
//! HTML is written one canonical way, which its rebuild writes its text with
//! too, so a value written back reads the same on the fixed-point check. XML
//! escapes only what its markup needs.

use std::fmt::Write as _;

use elide_codec::content::Charset;

use crate::references::CharacterReferences;

/// Where a value is written, which says how it is escaped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpanKind {
    /// Character data: `<`, `>`, and `&` are escaped.
    Text,
    /// An attribute value: quotes are escaped too, so the value cannot end
    /// early.
    Attribute,
    /// A comment body, written as it is: no reference is read in it.
    Comment,
    /// A CDATA payload, written as it is: no reference is read in it either, so
    /// one is written outside the section.
    #[cfg(feature = "xml")]
    Cdata,
}

impl SpanKind {
    /// `text` written here as `references` escapes it, each character
    /// `charset` lacks as a numeric character reference.
    pub(crate) fn escaped(
        self,
        text: &str,
        references: CharacterReferences,
        charset: &Charset,
    ) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match self.escape(c, references) {
                Some(escape) => out.push_str(escape),
                None => push_numeric(&mut out, c, charset),
            }
        }
        out
    }

    /// The escape `references` writes `c` with here, if it needs one: a
    /// carriage return too, which a reader would read as a line feed.
    fn escape(self, c: char, references: CharacterReferences) -> Option<&'static str> {
        use CharacterReferences::{Html, Xml};
        let attribute = match self {
            Self::Text => false,
            Self::Attribute => true,
            _ => return None,
        };
        Some(match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '\r' => "&#13;",
            '\u{a0}' if references == Html => "&nbsp;",
            '"' if attribute => "&quot;",
            '\'' if attribute && references == Xml => "&apos;",
            _ => return None,
        })
    }
}

/// `text` with each character `charset` lacks written as a numeric character
/// reference outside the CDATA section it is in.
#[cfg(feature = "xml")]
pub(super) fn cdata_referenced(text: &str, charset: &Charset) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if charset.has(c) {
            out.push(c);
        } else {
            // Writing to a `String` cannot fail.
            let _ = write!(out, "]]>&#{};<![CDATA[", u32::from(c));
        }
    }
    out
}

/// Write `c` into `out`, as a numeric character reference if `charset` lacks
/// it.
fn push_numeric(out: &mut String, c: char, charset: &Charset) {
    if charset.has(c) {
        out.push(c);
    } else {
        // Writing to a `String` cannot fail.
        let _ = write!(out, "&#{};", u32::from(c));
    }
}
