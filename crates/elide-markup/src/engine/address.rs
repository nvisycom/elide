//! [`MarkupSpan`]: where a markup item's value was read from and is written
//! back.
//!
//! The [`MarkupAddresser`] maps a decoded range to and from the raw bytes
//! through it.

use std::ops::Range;

use elide_codec::content::Charset;
use elide_codec::extract::{
    ExtractedItem, ItemEdit, OffsetMap, Passage, Rewrite, SourceAddresser, Splice,
};
use elide_core::modality::text::SourceRef;
use elide_core::{Error, Result};

use super::escape::SpanKind;
#[cfg(feature = "xml")]
use super::escape::cdata_referenced;
use super::percent::decode_percent;
use crate::references::{CharacterReferences, decode_references};

/// A markup [`ExtractedItem`] addressed by the source bytes its `value` was
/// read from.
///
/// [`ExtractedItem`]: elide_codec::extract::ExtractedItem
pub(super) type MarkupItem = ExtractedItem<MarkupSpan>;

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
pub(super) struct MarkupSpan {
    /// The *inner* raw bytes the value was read from: a text run, an attribute
    /// value between its quotes, a comment body between `<!--` and `-->`, a
    /// CDATA payload between `<![CDATA[` and `]]>`.
    pub(super) range: Range<usize>,
    /// The map from the value back onto [`range`].
    ///
    /// [`range`]: Self::range
    pub(super) offsets: OffsetMap,
    /// How a new value is escaped where it lands.
    pub(super) kind: SpanKind,
    /// The value as read, which a write-back compares the current value
    /// against.
    pub(super) read: String,
    /// The whole markup the value stands for (a comment, a `<meta>` tag), which
    /// goes with it once a redaction empties it.
    pub(super) unit: Option<Range<usize>>,
    /// The rules a new value is escaped by: HTML's is one canonical way.
    references: CharacterReferences,
}

impl MarkupSpan {
    /// The span of the escaped `kind` text at `range` of `raw`, its references
    /// decoded by `references`, and an attribute value's percent-encoded
    /// characters too.
    pub(super) fn escaped(
        raw: &str,
        range: Range<usize>,
        kind: SpanKind,
        references: CharacterReferences,
    ) -> Self {
        let read = decode_references(&raw[range.clone()], range.start, references);
        let read = match kind {
            SpanKind::Attribute => decode_percent(read),
            _ => read,
        };
        Self {
            range,
            offsets: read.offsets,
            kind,
            read: read.text,
            unit: None,
            references,
        }
    }

    /// The span of the comment body at `range` of `raw`, read as it is.
    pub(super) fn comment(raw: &str, range: Range<usize>) -> Self {
        Self::verbatim(raw, range, SpanKind::Comment)
    }

    /// The span of the CDATA payload at `range` of `raw`, read as it is.
    #[cfg(feature = "xml")]
    pub(super) fn cdata(raw: &str, range: Range<usize>) -> Self {
        Self::verbatim(raw, range, SpanKind::Cdata)
    }

    /// The span of the text at `range` of `raw`, read as it is, written back as
    /// `kind`.
    fn verbatim(raw: &str, range: Range<usize>, kind: SpanKind) -> Self {
        Self {
            read: raw[range.clone()].to_owned(),
            offsets: OffsetMap::identity(range.start, range.len()),
            range,
            kind,
            unit: None,
            // Read as it is: no reference is read in it.
            references: CharacterReferences::Xml,
        }
    }

    /// The span of a separator reading as `value`, which stands for the markup
    /// at `range`: it maps to no source text, so nothing is written back over
    /// it.
    pub(super) fn separator(range: Range<usize>, value: &str) -> Self {
        Self {
            range,
            offsets: OffsetMap::default(),
            kind: SpanKind::Text,
            read: value.to_owned(),
            unit: None,
            references: CharacterReferences::Xml,
        }
    }

    /// This span, standing for the whole markup at `unit` of the document.
    #[must_use]
    pub(super) fn with_unit(mut self, unit: Range<usize>) -> Self {
        self.unit = Some(unit);
        self
    }

    /// The whole markup that goes when the value is `value`: the unit this
    /// span stands for, once a redaction has emptied it. A unit read empty
    /// stays while its value does.
    pub(super) fn removal(&self, value: &str) -> Option<&Range<usize>> {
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
    pub(super) fn write_back(&self, value: &str, charset: &Charset) -> Result<Option<Splice>> {
        let Some(Rewrite { raw, text }) = self.offsets.rewrite(&self.read, value) else {
            return Ok(None);
        };
        // A cover's mark the charset lacks is drawn as one it has, wherever it
        // lands; any other character it lacks is a reference, but in a comment.
        let text = charset.drawn(text);
        let text = match self.kind {
            SpanKind::Text | SpanKind::Attribute => {
                self.kind.escaped(&text, self.references, charset)
            }
            #[cfg(feature = "xml")]
            SpanKind::Cdata => cdata_referenced(&text, charset),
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

/// Maps a markup item's decoded value range to/from its raw source bytes
/// through its [`MarkupSpan`]'s offset map, single-file (no part tag).
#[derive(Debug, Default)]
pub(super) struct MarkupAddresser;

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
    use elide_core::modality::DataWriter;
    use elide_core::modality::text::{TextLocation, TextReplacement};
    use elide_core::redaction::Redactions;

    use super::*;
    use crate::engine::test_util::{Doc, TestDialect, chunk_where, replace};

    /// Write `[NAME]` over `location` of `doc`.
    async fn name_at(doc: &mut Doc, location: TextLocation) -> Result<()> {
        let replaced = TextReplacement::replaced("[NAME]");
        doc.write_at(Redactions::from([(location, replaced)])).await
    }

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
        #[cfg(feature = "xml")]
        {
            let cdata = MarkupSpan::cdata(raw, 3..4);
            let splice = cdata.write_back("a日b", &windows_1252()).unwrap().unwrap();
            assert_eq!(splice.text, "a]]>&#26085;<![CDATA[b");
        }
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

    /// A value is escaped for where it lands, as its dialect writes it.
    #[test]
    fn a_value_is_escaped_as_its_dialect_writes_it() {
        let raw = "<p>x</p>";
        let value = "<a> & \"b\" 'c'\r\u{a0}";
        let write = |kind, references| {
            let span = MarkupSpan::escaped(raw, 3..4, kind, references);
            span.write_back(value, Charset::utf8())
                .unwrap()
                .unwrap()
                .text
        };
        assert_eq!(
            write(SpanKind::Text, CharacterReferences::Xml),
            "&lt;a&gt; &amp; \"b\" 'c'&#13;\u{a0}"
        );
        assert_eq!(
            write(SpanKind::Attribute, CharacterReferences::Xml),
            "&lt;a&gt; &amp; &quot;b&quot; &apos;c&apos;&#13;\u{a0}"
        );
        assert_eq!(
            write(SpanKind::Text, CharacterReferences::Html),
            "&lt;a&gt; &amp; \"b\" 'c'&#13;&nbsp;"
        );
        assert_eq!(
            write(SpanKind::Attribute, CharacterReferences::Html),
            "&lt;a&gt; &amp; &quot;b&quot; 'c'&#13;&nbsp;"
        );
    }

    #[test]
    fn lift_carries_the_exact_source_span() {
        // Text preceded by tags: the chunk's stream offset differs from the raw
        // byte offset, so `source` must point at the raw bytes, not the stream.
        let raw = "<root><name>Alice Carter</name></root>";
        let doc = Doc::new::<TestDialect>(raw);
        let chunk = chunk_where(&doc, |t| t == "Alice Carter");
        // Redact "Carter", value-local [6, 12).
        let lifted = doc
            .lift(&chunk, TextLocation::inline(6..12))
            .expect("in bounds");
        let want = raw.find("Carter").unwrap();
        assert_eq!(
            lifted.source_refs(),
            &[SourceRef::new(want..want + "Carter".len())][..]
        );
    }

    /// After a write, a finding lifts to its bytes in the source as read,
    /// through both the write and the references before it.
    #[tokio::test]
    async fn a_finding_after_a_write_lifts_to_the_source_as_read() {
        let raw = "<r><n>long &amp; secret</n></r>";
        let mut doc = Doc::new::<TestDialect>(raw);
        replace(&mut doc, "long", TextReplacement::replaced("X")).await;
        let chunk = chunk_where(&doc, |text| text == "X & secret");
        let local = chunk.data.as_str().find("secret").unwrap();
        let lifted = doc
            .lift(&chunk, TextLocation::inline(local..local + 6))
            .expect("lifts");
        let at = raw.find("secret").unwrap();
        assert_eq!(lifted.source_refs(), [SourceRef::new(at..at + 6)]);
        let replaced = TextReplacement::replaced("Y");
        doc.write_at(Redactions::from([(lifted, replaced)]))
            .await
            .unwrap();
        assert_eq!(doc.encoded(), "<r><n>X &amp; Y</n></r>");
    }

    #[tokio::test]
    async fn redacts_a_node_located_only_by_source() {
        // A caller with only raw coordinates (no decoded range) locates the
        // node by a bare, part-less `SourceRef`: a markup document is a single
        // file.
        let raw = "<root><name>Alice</name></root>";
        let mut doc = Doc::new::<TestDialect>(raw);
        let at = raw.find("Alice").unwrap();
        let location = TextLocation::marked_source(SourceRef::new(at..at + "Alice".len()));
        name_at(&mut doc, location).await.unwrap();
        assert_eq!(doc.encoded(), "<root><name>[NAME]</name></root>");
    }

    /// A source reference that addresses no item is a caller's mistake, an
    /// error rather than a silent no-op that would leave a green audit over an
    /// unredacted document: one tagged with a part, which a single file has
    /// none of, and one past the document.
    #[tokio::test]
    async fn a_source_ref_addressing_no_item_is_rejected() {
        let raw = "<root><name>Alice</name></root>";
        let at = raw.find("Alice").unwrap();
        let past = raw.len() + 4;
        for reference in [
            SourceRef::in_part(at..at + "Alice".len(), "some/part.xml"),
            SourceRef::new(past..past + 3),
        ] {
            let mut doc = Doc::new::<TestDialect>(raw);
            let location = TextLocation::marked_source(reference);
            let error = name_at(&mut doc, location).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::MalformedInput);
        }
    }

    #[tokio::test]
    async fn a_text_or_attribute_value_is_redacted_where_it_was_read() {
        for (raw, needle, out) in [
            (
                "<root><name>Alice</name></root>",
                "Alice",
                "<root><name>[NAME]</name></root>",
            ),
            (
                r#"<user email="alice@example.com">Bob</user>"#,
                "alice@example.com",
                r#"<user email="[NAME]">Bob</user>"#,
            ),
            (
                "<p>contact alice@example.com today</p>",
                "alice@example.com",
                "<p>contact [NAME] today</p>",
            ),
        ] {
            let mut doc = Doc::new::<TestDialect>(raw);
            replace(&mut doc, needle, TextReplacement::replaced("[NAME]")).await;
            assert_eq!(doc.encoded(), out, "{raw}");
        }
    }
}
