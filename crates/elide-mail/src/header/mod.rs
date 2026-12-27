//! Header field values read from their raw bytes.
//!
//! Each display name, address, comment, unstructured text, and naming MIME
//! parameter is an [`Item`], its text as a reader reads it ([`Decoded`]) mapped
//! back onto the raw bytes and the syntax it came from, so a change is written
//! back over only what it changed.

mod address;
mod lex;
mod mime;
mod text;

use std::iter;
use std::ops::Range;

use elide_core::Result;

pub(crate) use self::address::{addresses, identifiers};
use self::lex::{Delimiter, Token};
pub(crate) use self::mime::{Param, Params, mime};
pub(crate) use self::text::{Decoded, is_token, unstructured};
use crate::edit::{self, Edit};
use crate::encoding::{self, Form, LineEnding, Naming};

/// What a header item is within its field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    /// A display name, or a group's name.
    Name,
    /// An address.
    Address,
    /// A message identifier, written as an address is (`id-left@id-right`).
    Identifier,
    /// A comment in a structured value: an address list, a MIME value, or a
    /// structural one.
    Comment,
    /// Text: an unstructured value, or a metadata field's whole value.
    Text,
    /// A MIME parameter naming the part.
    Param,
}

impl Slot {
    /// Whether the item is written as an address: an address, or an
    /// identifier written as one, whose atoms take `@` and no space.
    pub(crate) fn is_address(self) -> bool {
        matches!(self, Self::Address | Self::Identifier)
    }
}

/// One item of a header field: what it is, its text, and its raw bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    /// What it is.
    pub(crate) slot: Slot,
    /// Its text, mapped onto the raw bytes.
    pub(crate) decoded: Decoded,
    /// The raw bytes it is written in, which writing it again whole
    /// replaces: a name's from its first word to its last, a comment's inside
    /// its parentheses, a parameter's from its name to its value's end (its
    /// first section's, written in sections).
    pub(crate) extent: Range<usize>,
    /// A parameter's later sections (RFC 2231), each from the `;` before it
    /// to its value's end, removed when the item is written again whole.
    /// Other parameters may stand between them, and are kept.
    pub(crate) sections: Vec<Range<usize>>,
    /// A parameter's name.
    pub(crate) param: Option<String>,
    /// The forms a parameter must not be written again whole in: those
    /// others of its name are written in, or may take, so it would be read
    /// among them.
    pub(crate) taken: Vec<Form>,
}

impl Item {
    /// The item `slot` reading as `decoded`, written in `extent` alone.
    pub(crate) fn new(slot: Slot, decoded: Decoded, extent: Range<usize>) -> Self {
        Self {
            slot,
            decoded,
            extent,
            sections: Vec::new(),
            param: None,
            taken: Vec::new(),
        }
    }

    /// Whether the raw bytes `raw` lie within one stretch the item is written
    /// in, so can be written over as one edit.
    pub(crate) fn holds(&self, raw: &Range<usize>) -> bool {
        self.stretches().any(|stretch| edit::covers(stretch, raw))
    }

    /// Whether the comment whose inside is the raw bytes it is given is read
    /// as part of this item: one within an unquoted parameter value, which
    /// its text maps onto. A name or an address reads none of its comments,
    /// and one beside a parameter's value is not within it. The text's map
    /// is built once, for every comment asked of.
    pub(crate) fn holds_comments(&self) -> impl Fn(&Range<usize>) -> bool + '_ {
        let offsets = (self.slot == Slot::Param).then(|| self.decoded.offsets());
        move |inside| {
            // From its opening parenthesis, which a blank comment has alone.
            let opened = inside.start - 1..inside.end;
            offsets.as_ref().is_some_and(|offsets| {
                self.holds(&opened) && !offsets.decoded_ranges(opened).is_empty()
            })
        }
    }

    /// `text` written over the raw bytes `raw` of this item, escaped for
    /// where it lands, if it can be written there as it is.
    pub(crate) fn fit(&self, raw: &Range<usize>, text: &str) -> Option<String> {
        self.decoded.fit(raw, text, self.slot.is_address())
    }

    /// Whether the raw bytes `raw` start and end within the stretches the
    /// item is written in, though perhaps in two of them: a character split
    /// between a parameter's sections spans the bytes between.
    pub(crate) fn reaches(&self, raw: &Range<usize>) -> bool {
        let within = |at: usize| {
            self.stretches()
                .any(|stretch| stretch.start <= at && at <= stretch.end)
        };
        within(raw.start) && within(raw.end)
    }

    /// Its extent, then its later sections.
    pub(crate) fn stretches(&self) -> impl Iterator<Item = &Range<usize>> {
        iter::once(&self.extent).chain(&self.sections)
    }

    /// The edits writing `value` whole in this item's place, from `column` of
    /// its line: over its extent, its later sections removed.
    ///
    /// # Errors
    ///
    /// [`Redaction`](elide_core::ErrorKind::Redaction) if it is a parameter
    /// no form left to it fits `value` in.
    pub(crate) fn rewritten(
        &self,
        column: usize,
        value: &str,
        le: LineEnding,
    ) -> Result<Vec<Edit>> {
        let text = match self.slot {
            Slot::Name => encoding::phrase(value, column, le),
            Slot::Address | Slot::Identifier => value.to_owned(),
            Slot::Comment => encoding::comment(value, column, le),
            Slot::Text => encoding::unstructured(value, column, le),
            Slot::Param => {
                let naming = Naming {
                    name: self.param.as_deref().unwrap_or("name"),
                    taken: &self.taken,
                };
                encoding::parameter(&naming, value, column, le)?
            }
        };
        Ok(iter::once(Edit::new(self.extent.clone(), text))
            .chain(
                self.sections
                    .iter()
                    .map(|section| Edit::new(section.clone(), String::new())),
            )
            .collect())
    }
}

/// The items of a structural value (a date, a MIME version, a transfer
/// encoding): its comments, the one text it holds a reader does not need
/// (`1.0 (produced by Jane)`), which can name anyone.
pub(crate) fn structural(raw: &[u8], range: Range<usize>) -> Vec<Item> {
    comments(raw, &lex::tokens(raw, range, b"")).collect()
}

/// Where the token of the structural value `range` of `raw` is (a transfer
/// encoding's `8bit`), its space and comments around it left out: an empty
/// range where it would go when the value has none, before its first
/// comment, or where the value starts.
pub(crate) fn mechanism(raw: &[u8], range: Range<usize>) -> Range<usize> {
    let start = range.start;
    let tokens = lex::tokens(raw, range, b"");
    tokens
        .iter()
        .find_map(|token| match token {
            Token::Word(range) => Some(range.clone()),
            _ => None,
        })
        .or_else(|| {
            let comment = tokens
                .iter()
                .find(|token| matches!(token, Token::Comment(_)))?;
            let at = comment.range().start;
            Some(at..at)
        })
        .unwrap_or(start..start)
}

/// An item for each non-empty comment of `tokens`, its text inside its
/// parentheses.
fn comments<'a>(raw: &'a [u8], tokens: &'a [Token]) -> impl Iterator<Item = Item> + 'a {
    tokens.iter().filter_map(move |token| {
        let Token::Comment(range) = token else {
            return None;
        };
        let mut decoded = Decoded::default();
        decoded.delimited(raw, range.clone(), Delimiter::Comment);
        let decoded = decoded.finished();
        if decoded.text.trim().is_empty() {
            return None;
        }
        Some(Item::new(Slot::Comment, decoded, inside(raw, range)))
    })
}

/// Each comment in the raw bytes `range` of `raw`, an item `slot` is
/// written in, blank ones too, in source order: all of it, its parentheses
/// included, and its inside. In an address a `[` opens a domain literal, as
/// it does where the address was read, so a `(` within one opens no comment.
pub(crate) fn comments_within(
    raw: &[u8],
    range: Range<usize>,
    slot: Slot,
) -> Vec<(Range<usize>, Range<usize>)> {
    let specials: &[u8] = if slot.is_address() { b"[" } else { b"" };
    lex::tokens(raw, range, specials)
        .iter()
        .filter_map(|token| match token {
            Token::Comment(range) => Some((range.clone(), inside(raw, range))),
            _ => None,
        })
        .collect()
}

/// The inside of the comment at the raw bytes `range`: its text, without
/// its parentheses (one left open has none to close it).
fn inside(raw: &[u8], range: &Range<usize>) -> Range<usize> {
    let closed = lex::is_closed(raw, range.clone());
    range.start + 1..range.end - usize::from(closed)
}

/// The column of the byte `at` of `raw` on its line: how many bytes stand
/// before it there.
pub(crate) fn column(raw: &[u8], at: usize) -> usize {
    at - raw[..at]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |newline| newline + 1)
}

/// Whether `b` is folding white space: a space, a tab, or a line break.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}
