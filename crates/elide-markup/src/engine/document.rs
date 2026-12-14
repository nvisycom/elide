//! [`MarkupDocument`]: a decoded markup document, and the [`MarkupLoader`] that
//! reads one.
//!
//! Re-serialisation preserves the document **verbatim**: [`MarkupDocument`]
//! writes back only the stretch of each item's value a redaction changed,
//! escaped for where it lands, leaving the declaration, whitespace, attribute
//! quoting, character references, and everything outside the redacted stretches
//! byte-identical. An item standing for a whole unit (a comment, a `<meta>`
//! field) that a redaction empties takes the unit with it. Splices apply in one
//! pass, so an earlier edit's length delta never shifts a later span.

use std::ops::Range;

use elide_codec::content::{Charset, ContentData};
use elide_codec::extract::{self, ExtractStream, OffsetMap, ReadFrom, Splice};
use elide_codec::{Decoded, DocumentLoader, EncodeContext, FormatId, LocalId, Native, StreamMut};
use elide_core::Result;
use elide_core::content::{ContentClass, EffectiveContentPolicy};
use elide_core::modality::text::Text;

use super::address::{MarkupAddresser, MarkupItem, MarkupSpan};
use super::charset;
use super::config::MarkupConfig;
use super::parser::{MarkupItems, build_items};
use crate::sanitize::MarkupSanitizer;

/// The id of a markup document's body stream.
const BODY_ID: &str = "body";

/// The id of a markup document's property stream.
const PROPERTIES_ID: &str = "properties";

/// A decoded markup document: its body [`ExtractStream`] and the stream of its
/// properties over the retained raw source, re-serialised by splicing each item
/// back at its source span, then checked against the sanitizer the decode
/// applied.
pub(crate) struct MarkupDocument {
    /// The body items.
    body: ExtractStream<MarkupSpan>,
    /// The fields of the document's properties (an HTML `<meta>`), each a
    /// segment named by its field, when it has any.
    properties: Option<ExtractStream<MarkupSpan>>,
    /// The retained (sanitized) raw document.
    raw: String,
    /// The sanitizer the decode applied, which the output must pass.
    sanitizer: MarkupSanitizer,
}

impl Native for MarkupDocument {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        let mut streams = vec![(
            LocalId::new(BODY_ID),
            StreamMut::new::<Text, _>(&mut self.body),
        )];
        if let Some(properties) = &mut self.properties {
            streams.push((
                LocalId::new(PROPERTIES_ID),
                StreamMut::new::<Text, _>(properties),
            ));
        }
        streams
    }

    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData> {
        let properties = self.properties.iter().flat_map(|stream| stream.items());
        let items = self.body.items().iter().chain(properties);
        let out = splice(&self.raw, items, context.charset)?;
        Ok(ContentData::new(out.into_bytes().into()))
    }

    fn validate(&self, output: &ContentData) -> Result<()> {
        self.sanitizer.check(&output.decode()?)
    }
}

/// The loader of a markup format: its id, and how the shared engine reads its
/// documents. The XML and HTML formats are each one.
pub(crate) struct MarkupLoader {
    /// The format the documents are decoded as.
    pub(crate) format_id: FormatId,
    /// How the engine reads them.
    pub(crate) config: MarkupConfig,
}

impl DocumentLoader for MarkupLoader {
    /// Decode `content` as a markup document: read in its charset, rebuilt by
    /// the sanitizer of its dialect under `policy`, its surviving charset
    /// declaration made to name the charset it is read in, then parsed into its
    /// body items and the fields of its properties over the rebuilt source,
    /// which the output is checked against on encode, and written back in the
    /// same charset, a character it lacks as a character reference.
    async fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> Result<Decoded> {
        let dialect = self.config.dialect();
        let declared = charset::declared(content.as_bytes(), dialect);
        let (text, charset) = Charset::read(&content, declared.as_deref())?;
        let sanitizer = MarkupSanitizer::new(dialect, policy);
        let mut rebuilt = sanitizer.sanitize(text)?;
        // The text items are read from maps onto the rebuilt text, that onto
        // the text as read, and that onto the bytes.
        let mut offsets = charset
            .offsets(content.as_bytes())
            .compose(&rebuilt.offsets);
        let mut undisplayed = rebuilt.undisplayed;
        if let Some(reconciled) = charset::reconcile(&mut rebuilt.text, &charset, dialect) {
            offsets = offsets.compose(&reconciled);
            undisplayed = undisplayed
                .into_iter()
                .filter_map(|range| reconciled_range(&reconciled, range))
                .collect();
        }
        let MarkupItems { body, properties } =
            build_items(&rebuilt.text, self.config, &undisplayed)?;
        let stream = |items, offsets| {
            ExtractStream::new(
                self.format_id,
                items,
                ReadFrom::new(MarkupAddresser, offsets),
            )
        };
        let properties = (!properties.is_empty())
            .then(|| stream(properties, offsets.clone()).with_class(ContentClass::Properties));
        let native = MarkupDocument {
            body: stream(body, offsets),
            properties,
            raw: rebuilt.text,
            sanitizer,
        };
        Ok(Decoded::new(native, Vec::new())
            .with_stripped(rebuilt.stripped)
            .with_charset(charset))
    }
}

/// The stretch of the text the charset declaration was reconciled in that the
/// stretch `range` of the text before is, through the map `reconciled` from
/// the one back onto the other.
fn reconciled_range(reconciled: &OffsetMap, range: Range<usize>) -> Option<Range<usize>> {
    let ranges = reconciled.decoded_ranges(range);
    Some(ranges.first()?.start..ranges.last()?.end)
}

/// A unit an emptied item takes with it: where its removal lands in the output,
/// and the writes of the items inside it, set aside in case it stays.
struct Removal {
    at: usize,
    unit: Range<usize>,
    inside: Vec<Splice>,
}

/// Write each item's current value back into `raw`, returning the rebuilt
/// string: only the stretch of each item a redaction changed, escaped for where
/// it lands in `charset`, and the whole unit an emptied item stands for, with
/// every other item inside it. A unit whose removal would join what is left
/// around it into markup (a character reference, a tag, XML's `]]>`), as the
/// other removals and rewrites leave it, is kept, its value emptied.
///
/// Item spans come from disjoint quick-xml events over this same `raw`, so they
/// never overlap but for those inside a unit.
fn splice<'i>(
    raw: &str,
    items: impl IntoIterator<Item = &'i MarkupItem>,
    charset: &Charset,
) -> Result<String> {
    // Each write with the span of the item it writes.
    let mut writes = Vec::new();
    let mut units = Vec::new();
    for item in items {
        let span = &item.address;
        if let Some(write) = span.write_back(&item.value, charset)? {
            writes.push((span.range.clone(), write));
        }
        units.extend(span.removal(&item.value).cloned());
    }
    writes.sort_by_key(|(range, _)| range.start);
    units.sort_by_key(|unit| unit.start);
    // One walk in source order: each unit removed, the writes inside it set
    // aside, and where it lands found from how much the splices before it
    // grew or shrank the text.
    let mut writes = writes.into_iter().peekable();
    let mut splices = Vec::with_capacity(writes.len() + units.len());
    let mut removals = Vec::with_capacity(units.len());
    let mut at = 0;
    let mut copied = 0;
    for unit in units {
        while let Some((_, write)) = writes.next_if(|(range, _)| range.start < unit.start) {
            at += write.raw.start - copied + write.text.len();
            copied = write.raw.end;
            splices.push(write);
        }
        let inside = std::iter::from_fn(|| {
            writes
                .next_if(|(range, _)| range.end <= unit.end)
                .map(|(_, write)| write)
        })
        .collect();
        at += unit.start - copied;
        copied = unit.end;
        splices.push(Splice::new(unit.clone(), ""));
        removals.push(Removal { at, unit, inside });
    }
    splices.extend(writes.map(|(_, write)| write));
    let out = extract::splice(raw, splices)?;
    let kept = joining(&out, removals);
    if kept.is_empty() {
        return Ok(out);
    }
    // A unit kept goes back where it landed, the items inside it written back.
    // It starts with `<` and ends with `>`, which join nothing around them, so
    // no other removal changes its verdict.
    let mut joined = String::with_capacity(out.len());
    let mut copied = 0;
    for Removal { at, unit, inside } in kept {
        joined.push_str(&out[copied..at]);
        let inside = inside
            .into_iter()
            .map(|write| {
                Splice::new(
                    write.raw.start - unit.start..write.raw.end - unit.start,
                    write.text,
                )
            })
            .collect();
        joined.push_str(&extract::splice(&raw[unit], inside)?);
        copied = at;
    }
    joined.push_str(&out[copied..]);
    Ok(joined)
}

/// Those of `removals`, in order, whose removal joins what `out` holds around
/// where it lands into markup: a character reference, a tag, or XML's `]]>`.
fn joining(out: &str, removals: Vec<Removal>) -> Vec<Removal> {
    let bytes = out.as_bytes();
    let continues = |b: u8| b.is_ascii_alphanumeric() || b == b'#';
    // Where the run of ASCII letters, digits, and `#` ending at `scanned`
    // starts, read once across every landing.
    let (mut run, mut scanned) = (0, 0);
    removals
        .into_iter()
        .filter(|removal| {
            let at = removal.at;
            if let Some(stop) = bytes[scanned..at].iter().rposition(|&b| !continues(b)) {
                run = scanned + stop + 1;
            }
            scanned = at;
            let (before, after) = out.split_at(at);
            let reference = out[..run].ends_with('&')
                && after.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '#' | ';'));
            reference
                || before.ends_with('<')
                || (before.ends_with("]]") && after.starts_with('>'))
                || (before.ends_with(']') && after.starts_with("]>"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use elide_codec::Stream;
    use elide_core::ErrorKind;
    use elide_core::modality::text::{SourceRef, TextLocation, TextReplacement};
    use elide_core::modality::{Chunk, DataWriter};
    use elide_core::redaction::Redactions;

    use super::*;
    use crate::engine::test_util::stream;
    #[cfg(feature = "html")]
    use crate::engine::vocabulary::HTML;

    /// A markup body stream over its raw source, spliced back the way
    /// [`MarkupDocument`] does.
    struct Doc {
        stream: ExtractStream<MarkupSpan>,
        raw: String,
    }

    impl Doc {
        fn new(raw: &str, config: MarkupConfig) -> Self {
            Doc {
                stream: stream(raw, config),
                raw: raw.to_owned(),
            }
        }

        fn encoded(&self) -> String {
            splice(&self.raw, self.stream.items(), Charset::utf8()).unwrap()
        }
    }

    fn load(raw: &str) -> Doc {
        Doc::new(raw, MarkupConfig::Xml)
    }

    /// The first body chunk whose text satisfies `pred`.
    fn chunk_where(doc: &mut Doc, pred: impl Fn(&str) -> bool) -> Chunk<Text> {
        doc.stream
            .chunks()
            .unwrap()
            .into_iter()
            .find(|c| pred(c.data.as_str()))
            .expect("chunk")
    }

    /// Where `needle` reads in `chunk`, in the stream's coordinates.
    fn inline_at(chunk: &Chunk<Text>, needle: &str) -> TextLocation {
        let start =
            chunk.location.range().unwrap().start + chunk.data.as_str().find(needle).unwrap();
        TextLocation::inline(start..start + needle.len())
    }

    /// Write `replacement` over `location`.
    async fn write(doc: &mut Doc, location: TextLocation, replacement: &str) -> Result<()> {
        let redactions = Redactions::from([(location, TextReplacement::replaced(replacement))]);
        doc.stream.write_at(redactions).await
    }

    /// Redact each of `needles` where it reads in the decoded body, the way the
    /// pipeline does: found in a chunk, lifted to source coordinates, written.
    async fn redact(doc: &mut Doc, needles: &[(&str, &str)]) {
        let mut redactions = Redactions::new();
        for (needle, replacement) in needles {
            let chunk = chunk_where(doc, |text| text.contains(needle));
            let at = chunk.data.as_str().find(needle).unwrap();
            let location = doc
                .stream
                .lift(&chunk, TextLocation::inline(at..at + needle.len()))
                .expect("lifts");
            redactions.push(location, TextReplacement::replaced(*replacement));
        }
        doc.stream.write_at(redactions).await.unwrap();
    }

    #[tokio::test]
    async fn character_references_read_decoded_and_untouched_ones_keep_their_spelling() {
        let raw = "<r><n>Write to jane&#46;roe&#64;example.com &amp; A&#x26;B</n></r>";
        let mut doc = load(raw);
        // The run reads decoded, as one chunk.
        chunk_where(&mut doc, |text| {
            text == "Write to jane.roe@example.com & A&B"
        });
        redact(&mut doc, &[("jane.roe@example.com", "[EMAIL]")]).await;
        assert_eq!(
            doc.encoded(),
            "<r><n>Write to [EMAIL] &amp; A&#x26;B</n></r>"
        );
    }

    #[tokio::test]
    async fn an_attribute_value_reads_decoded_and_a_replacement_is_escaped() {
        let raw = r#"<r><a href="mailto:jane&#64;example.com">x</a><n>Tom</n></r>"#;
        let mut doc = load(raw);
        redact(
            &mut doc,
            &[("jane@example.com", "[EMAIL]"), ("Tom", "<\"name\" & co>")],
        )
        .await;
        assert_eq!(
            doc.encoded(),
            r#"<r><a href="mailto:[EMAIL]">x</a><n>&lt;"name" &amp; co&gt;</n></r>"#
        );
    }

    /// A percent-encoded address in a link is read as whatever opens the link
    /// reads it, and redacted over its whole raw spelling; escapes elsewhere
    /// keep theirs.
    #[tokio::test]
    async fn a_percent_encoded_attribute_value_reads_decoded() {
        let raw = concat!(
            r#"<r><a href="mailto:jane%40example.com?subject=Hi%20there">x</a>"#,
            r#"<a href="tel:%2B14155550142">y</a></r>"#,
        );
        let mut doc = load(raw);
        redact(
            &mut doc,
            &[("jane@example.com", "[EMAIL]"), ("+14155550142", "[PHONE]")],
        )
        .await;
        assert_eq!(
            doc.encoded(),
            concat!(
                r#"<r><a href="mailto:[EMAIL]?subject=Hi%20there">x</a>"#,
                r#"<a href="tel:[PHONE]">y</a></r>"#,
            )
        );
    }

    /// Text is not a URL: its `%XX` reads as written.
    #[test]
    fn percent_escapes_in_text_stay_as_written() {
        let mut doc = load("<r>jane%40example.com</r>");
        chunk_where(&mut doc, |text| text == "jane%40example.com");
    }

    /// After a write, a finding lifts to its bytes in the source as read,
    /// through both the write and the references before it.
    #[tokio::test]
    async fn a_finding_after_a_write_lifts_to_the_source_as_read() {
        let raw = "<r><n>long &amp; secret</n></r>";
        let mut doc = load(raw);
        redact(&mut doc, &[("long", "X")]).await;
        let chunk = chunk_where(&mut doc, |text| text == "X & secret");
        let local = chunk.data.as_str().find("secret").unwrap();
        let lifted = doc
            .stream
            .lift(&chunk, TextLocation::inline(local..local + 6))
            .expect("lifts");
        let at = raw.find("secret").unwrap();
        assert_eq!(lifted.source_refs(), [SourceRef::new(at..at + 6)]);
        redact(&mut doc, &[("secret", "Y")]).await;
        assert_eq!(doc.encoded(), "<r><n>X &amp; Y</n></r>");
    }

    #[test]
    fn encode_unchanged_round_trips_verbatim() {
        let raw = "<?xml version=\"1.0\"?>\n<root attr=\"x\">\n  <name>Alice</name>\n  <!-- note -->\n</root>\n";
        let doc = load(raw);
        assert_eq!(doc.encoded(), raw);
    }

    #[test]
    fn round_trips_verbatim_across_tricky_inputs() {
        for raw in [
            "\u{FEFF}<?xml version=\"1.0\"?><r>x</r>",
            "  <r>x</r>",
            "<r>café résumé</r>",
            "<r>a&amp;b</r>",
            "<r><![CDATA[üñ]]></r>",
        ] {
            let doc = load(raw);
            assert_eq!(doc.encoded(), raw, "round-trip changed: {raw:?}");
        }
    }

    #[test]
    fn lift_carries_the_exact_source_span() {
        // Text preceded by tags: the chunk's stream offset differs from the raw
        // byte offset, so `source` must point at the raw bytes, not the stream.
        let raw = "<root><name>Alice Carter</name></root>";
        let mut doc = load(raw);
        let chunk = chunk_where(&mut doc, |t| t == "Alice Carter");
        // Redact "Carter", value-local [6, 12).
        let lifted = doc
            .stream
            .lift(&chunk, TextLocation::inline(6..12))
            .expect("in bounds");
        // "Carter" sits at raw bytes 18..24 in the document.
        let want = "<root><name>Alice Carter".find("Carter").unwrap();
        assert_eq!(
            lifted.source_refs(),
            &[SourceRef::new(want..want + "Carter".len())][..]
        );
        assert_eq!(&raw[want..want + 6], "Carter");
    }

    #[tokio::test]
    async fn redacts_a_node_located_only_by_source() {
        // A caller with only raw coordinates (no decoded range) locates the node
        // by a bare, part-less `SourceRef`, XML is a single file.
        let raw = "<root><name>Alice</name></root>";
        let mut doc = load(raw);
        let at = raw.find("Alice").unwrap();
        let location = TextLocation::marked_source(SourceRef::new(at..at + "Alice".len()));
        write(&mut doc, location, "[NAME]").await.unwrap();
        assert_eq!(doc.encoded(), "<root><name>[NAME]</name></root>");
    }

    #[tokio::test]
    async fn a_part_tagged_source_ref_is_rejected_for_xml() {
        // XML is single-file; a part-tagged reference does not address it. The
        // caller supplied an explicit source coordinate to redact, so an
        // unresolvable one is an error, not a silent no-op that would leave a
        // green audit over an unredacted document.
        let raw = "<root><name>Alice</name></root>";
        let mut doc = load(raw);
        let at = raw.find("Alice").unwrap();
        let location = TextLocation::marked_source(SourceRef::in_part(
            at..at + "Alice".len(),
            "some/part.xml",
        ));
        let err = write(&mut doc, location, "[NAME]")
            .await
            .expect_err("part-tagged ref must be rejected");
        assert_eq!(err.kind(), ErrorKind::MalformedInput);
    }

    #[tokio::test]
    async fn an_out_of_range_source_ref_is_rejected_for_xml() {
        // A source span past the document resolves to no item, a caller mistake
        // (e.g. an off-by-one in a run→byte mapping), so it errors rather than
        // leaving a green audit over an unredacted document.
        let raw = "<root><name>Alice</name></root>";
        let mut doc = load(raw);
        let past = raw.len() + 4;
        let location = TextLocation::marked_source(SourceRef::new(past..past + 3));
        let err = write(&mut doc, location, "[NAME]")
            .await
            .expect_err("out-of-range source must be rejected");
        assert_eq!(err.kind(), ErrorKind::MalformedInput);
    }

    #[tokio::test]
    async fn redact_text_node() {
        let mut doc = load("<root><name>Alice</name></root>");
        let chunk = chunk_where(&mut doc, |t| t == "Alice");
        write(&mut doc, chunk.location, "[NAME]").await.unwrap();
        assert_eq!(doc.encoded(), "<root><name>[NAME]</name></root>");
    }

    #[tokio::test]
    async fn redact_attribute_value() {
        let mut doc = load(r#"<user email="alice@example.com">Bob</user>"#);
        let chunk = chunk_where(&mut doc, |t| t == "alice@example.com");
        write(&mut doc, chunk.location, "[EMAIL]").await.unwrap();
        assert_eq!(doc.encoded(), r#"<user email="[EMAIL]">Bob</user>"#);
    }

    #[tokio::test]
    async fn redact_cdata_body() {
        let mut doc = load("<doc><![CDATA[alice@example.com]]></doc>");
        let chunk = chunk_where(&mut doc, |t| t == "alice@example.com");
        write(&mut doc, chunk.location, "[EMAIL]").await.unwrap();
        assert_eq!(doc.encoded(), "<doc><![CDATA[[EMAIL]]]></doc>");
    }

    #[tokio::test]
    async fn redact_partial_text() {
        let mut doc = load("<p>contact alice@example.com today</p>");
        let chunk = chunk_where(&mut doc, |t| t.contains("alice@example.com"));
        let location = inline_at(&chunk, "alice@example.com");
        write(&mut doc, location, "[EMAIL]").await.unwrap();
        assert_eq!(doc.encoded(), "<p>contact [EMAIL] today</p>");
    }

    /// A lenient round-trip over the same engine, exercising our splice
    /// bookkeeping across a skipped region.
    #[cfg(feature = "html")]
    #[tokio::test]
    async fn redaction_after_a_skipped_style_is_byte_faithful() {
        // Redacting text that follows a skipped style sheet leaves it and all
        // other markup byte-identical, changing only the targeted span, the
        // splice offsets stay correct across the skipped region.
        let raw = r#"<p><style>a::after{content:"keep@x.com"}</style>mail alice@example.com</p>"#;
        let mut doc = Doc::new(raw, MarkupConfig::Html(&HTML));
        let chunk = chunk_where(&mut doc, |t| t.contains("alice@example.com"));
        let location = inline_at(&chunk, "alice@example.com");
        write(&mut doc, location, "[EMAIL]").await.unwrap();
        assert_eq!(
            doc.encoded(),
            r#"<p><style>a::after{content:"keep@x.com"}</style>mail [EMAIL]</p>"#
        );
    }

    /// Many comments removed, landing in one run of letters a removal could
    /// join into a reference, are written back in linear time.
    #[tokio::test]
    async fn encode_after_many_removals_stays_linear() {
        let n = 20_000;
        let raw = format!("<r>{}</r>", "a<!--c-->".repeat(n));
        let mut doc = load(&raw);
        let redactions: Redactions<Text> = doc
            .stream
            .chunks()
            .unwrap()
            .into_iter()
            .filter(|chunk| chunk.data.as_str() == "c")
            .map(|chunk| (chunk.location, TextReplacement::Removed))
            .collect();
        assert_eq!(redactions.len(), n);
        let started = std::time::Instant::now();
        doc.stream.write_at(redactions).await.unwrap();
        let out = doc.encoded();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(out, format!("<r>{}</r>", "a".repeat(n)));
    }
}
