//! [`MarkupSpan`]: where a markup item's value was read from and is written
//! back.
//!
//! The [`MarkupAddresser`] maps a decoded range to and from the raw bytes
//! through it.

use std::fmt::Write as _;
use std::ops::Range;

use elide_codec::content::Charset;
use elide_codec::extract::{
    ExtractedItem, ItemEdit, OffsetMap, Passage, Rewrite, SourceAddresser, Splice,
};
use elide_core::modality::text::SourceRef;
use elide_core::{Error, Result};
use quick_xml::escape::{escape, partial_escape};

use super::percent::decode_percent;
use crate::references::{CharacterReferences, decode_references};

/// A markup [`ExtractedItem`] addressed by the source bytes its `value` was
/// read from.
///
/// [`ExtractedItem`]: elide_codec::extract::ExtractedItem
pub(crate) type MarkupItem = ExtractedItem<MarkupSpan>;

/// Where an [`ExtractedItem`]'s value was read from in the retained raw
/// document, and how a new value is written back there.
///
/// The value is the text a reader sees: a text run's or an attribute value's
/// character references (`&amp;`, `&#64;`, HTML's `&nbsp;`) are decoded, an
/// attribute value's percent-encoded characters (`%40`) after them, and
/// [`offsets`] maps it back onto the raw bytes.
///
/// [`ExtractedItem`]: elide_codec::extract::ExtractedItem
/// [`offsets`]: Self::offsets
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MarkupSpan {
    /// The *inner* raw bytes the value was read from: a text run, an attribute
    /// value between its quotes, a comment body between `<!--` and `-->`, a
    /// CDATA payload between `<![CDATA[` and `]]>`.
    pub(crate) range: Range<usize>,
    /// The map from the value back onto [`range`].
    ///
    /// [`range`]: Self::range
    pub(crate) offsets: OffsetMap,
    /// How a new value is escaped where it lands.
    pub(crate) kind: SpanKind,
    /// The value as read, which a write-back compares the current value
    /// against.
    pub(crate) read: String,
    /// The whole markup the value stands for (a comment, a `<meta>` tag), which
    /// goes with it once a redaction empties it.
    pub(crate) unit: Option<Range<usize>>,
}

/// How a new value is escaped where an [`MarkupSpan`] lands.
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
    Cdata,
}

impl MarkupSpan {
    /// The span of the escaped `kind` text at `range` of `raw`, its references
    /// decoded by `references`, and an attribute value's percent-encoded
    /// characters too.
    pub(crate) fn escaped(
        raw: &str,
        range: Range<usize>,
        kind: SpanKind,
        references: CharacterReferences,
    ) -> Self {
        let read = decode_references(&raw[range.clone()], range.start, references);
        let read = match kind {
            SpanKind::Attribute => decode_percent(read),
            SpanKind::Text | SpanKind::Comment | SpanKind::Cdata => read,
        };
        Self::new(range, read.offsets, kind, read.text)
    }

    /// The span of the comment body at `range` of `raw`, read as it is.
    pub(crate) fn comment(raw: &str, range: Range<usize>) -> Self {
        Self::verbatim(raw, range, SpanKind::Comment)
    }

    /// The span of the CDATA payload at `range` of `raw`, read as it is.
    pub(crate) fn cdata(raw: &str, range: Range<usize>) -> Self {
        Self::verbatim(raw, range, SpanKind::Cdata)
    }

    /// The span of the text at `range` of `raw`, read as it is, written back as
    /// `kind`.
    fn verbatim(raw: &str, range: Range<usize>, kind: SpanKind) -> Self {
        let read = raw[range.clone()].to_owned();
        let offsets = OffsetMap::identity(range.start, range.len());
        Self::new(range, offsets, kind, read)
    }

    /// The span of a separator reading as `value`, which stands for the markup
    /// at `range`: it maps to no source text, so nothing is written back over
    /// it.
    pub(crate) fn separator(range: Range<usize>, value: &str) -> Self {
        Self::new(
            range,
            OffsetMap::default(),
            SpanKind::Text,
            value.to_owned(),
        )
    }

    fn new(range: Range<usize>, offsets: OffsetMap, kind: SpanKind, read: String) -> Self {
        Self {
            range,
            offsets,
            kind,
            read,
            unit: None,
        }
    }

    /// This span, standing for the whole markup at `unit` of the document.
    #[must_use]
    pub(crate) fn with_unit(mut self, unit: Range<usize>) -> Self {
        self.unit = Some(unit);
        self
    }

    /// The whole markup that goes when the value is `value`: the unit this
    /// span stands for, once a redaction has emptied it. A unit read empty
    /// stays while its value does.
    pub(crate) fn removal(&self, value: &str) -> Option<&Range<usize>> {
        self.unit
            .as_ref()
            .filter(|_| value.is_empty() && !self.read.is_empty())
    }

    /// The [`Splice`] that writes `value` back over this span; `None` while
    /// `value` is as read, and for a separator, which stands for its markup.
    ///
    /// Only the stretch between the longest unchanged start and end is
    /// rewritten, widened to whole character references, so a reference the
    /// redaction did not touch keeps its spelling.
    ///
    /// A character `charset` lacks is written as a character reference, in a
    /// CDATA payload outside the section. A comment has no escape: a cover's
    /// mark is drawn as one the charset has, and any other character it lacks
    /// is refused, as the output could only hold it in another charset than the
    /// document declares.
    ///
    /// # Errors
    ///
    /// [`Redaction`] for a character `charset` lacks written into a comment.
    ///
    /// [`Redaction`]: elide_core::ErrorKind::Redaction
    pub(crate) fn write_back(&self, value: &str, charset: &Charset) -> Result<Option<Splice>> {
        let Some(Rewrite { raw, text }) = self.offsets.rewrite(&self.read, value) else {
            return Ok(None);
        };
        // A cover's mark the charset lacks is drawn as one it has, wherever it
        // lands; any other character it lacks is a reference, but in a comment.
        let text = charset.drawn(text);
        let text = match self.kind {
            SpanKind::Text => referenced(&partial_escape(&*text), charset, false),
            SpanKind::Attribute => referenced(&escape(&*text), charset, false),
            SpanKind::Cdata => referenced(&text, charset, true),
            SpanKind::Comment => {
                if let Some(c) = text.chars().find(|&c| !charset.has(c)) {
                    return Err(Error::redaction(format!(
                        "a comment cannot hold `{c}`, which the document's charset {} lacks",
                        charset.name()
                    )));
                }
                text.into_owned()
            }
        };
        Ok(Some(Splice::new(raw, text)))
    }
}

/// `text` with each character `charset` lacks written as a numeric character
/// reference, closing and reopening the CDATA section around it when `cdata`.
fn referenced(text: &str, charset: &Charset, cdata: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if charset.has(c) {
            out.push(c);
            continue;
        }
        let code = u32::from(c);
        // Writing to a `String` cannot fail.
        let _ = if cdata {
            write!(out, "]]>&#{code};<![CDATA[")
        } else {
            write!(out, "&#{code};")
        };
    }
    out
}

/// Maps a markup item's decoded value range to/from its raw source bytes
/// through its [`MarkupSpan`]'s offset map, single-file (no part tag).
#[derive(Debug, Default)]
pub(crate) struct MarkupAddresser;

impl SourceAddresser<MarkupSpan> for MarkupAddresser {
    fn source_span(&self, item: &MarkupItem, local: Range<usize>) -> Vec<SourceRef> {
        item.address
            .offsets
            .raw_ranges(local)
            .into_iter()
            .map(SourceRef::new)
            .collect()
    }

    fn locate_source(&self, items: &[MarkupItem], source: &[SourceRef]) -> Vec<ItemEdit> {
        // XML is a single file, so its source references carry no part; reject
        // any part-tagged reference rather than misresolve it. Each reference
        // must lie within one item.
        let mut edits = Vec::with_capacity(source.len());
        for reference in source {
            let raw = &reference.range;
            let item = items.iter().enumerate().find(|(_, item)| {
                item.passage != Passage::Separator
                    && item.address.range.start <= raw.start
                    && raw.end <= item.address.range.end
            });
            let (None, Some((item, found))) = (&reference.part, item) else {
                return Vec::new();
            };
            let decoded = found.address.offsets.decoded_ranges(raw.clone());
            let (Some(first), Some(last)) = (decoded.first(), decoded.last()) else {
                return Vec::new();
            };
            edits.push(ItemEdit {
                item,
                local: first.start..last.end,
            });
        }
        edits
    }
}

#[cfg(test)]
mod tests {
    use elide_codec::content::ContentData;
    use elide_core::ErrorKind;

    use super::*;

    /// The charset windows-1252, which has `é` but not `日`.
    fn windows_1252() -> Charset {
        let content =
            ContentData::from_text("x").with_content_type("text/html; charset=windows-1252");
        Charset::read(&content, None).unwrap().1
    }

    #[test]
    fn a_character_the_charset_lacks_is_a_reference() {
        let raw = "<p>x</p>";
        let text = MarkupSpan::escaped(raw, 3..4, SpanKind::Text, CharacterReferences::Xml);
        let splice = text.write_back("é<日", &windows_1252()).unwrap().unwrap();
        assert_eq!(splice.text, "é&lt;&#26085;");
        let cdata = MarkupSpan::cdata(raw, 3..4);
        let splice = cdata.write_back("a日b", &windows_1252()).unwrap().unwrap();
        assert_eq!(splice.text, "a]]>&#26085;<![CDATA[b");
        // A cover's mark is drawn as `#` wherever it lands.
        let splice = text.write_back("██ 日", &windows_1252()).unwrap().unwrap();
        assert_eq!(splice.text, "## &#26085;");
        let attribute =
            MarkupSpan::escaped(raw, 3..4, SpanKind::Attribute, CharacterReferences::Xml);
        let splice = attribute.write_back("█", &windows_1252()).unwrap().unwrap();
        assert_eq!(splice.text, "#");
        let comment = MarkupSpan::comment(raw, 3..4);
        let splice = comment.write_back("é██", &windows_1252()).unwrap().unwrap();
        assert_eq!(splice.text, "é##");
        let error = comment.write_back("日", &windows_1252()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Redaction);
    }

    #[test]
    fn a_write_back_rewrites_only_the_changed_stretch_widened_to_whole_references() {
        let raw = "a&amp;b&amp;c";
        let span = MarkupSpan::escaped(raw, 0..raw.len(), SpanKind::Text, CharacterReferences::Xml);
        // "a&b&c" → "a&X&c": the middle `b` alone.
        assert_eq!(
            span.write_back("a&X&c", Charset::utf8()).unwrap(),
            Some(Splice::new(6..7, "X"))
        );
        // "a&b&c" → "a?b&c": the first reference, whole.
        assert_eq!(
            span.write_back("a?b&c", Charset::utf8()).unwrap(),
            Some(Splice::new(1..6, "?"))
        );
        // An insertion lands on the character after it.
        assert_eq!(
            span.write_back("a&b&cd", Charset::utf8()).unwrap(),
            Some(Splice::new(12..13, "cd"))
        );
        assert_eq!(span.write_back("a&b&c", Charset::utf8()).unwrap(), None);
    }
}
