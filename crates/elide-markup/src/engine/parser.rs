//! Markup parser: one streaming pass over an XML or HTML document into
//! extracted items.
//!
//! Each item (a text run, an attribute value, a comment body, a CDATA payload)
//! records the source span it was read from, so the [`MarkupDocument`] can
//! splice a changed value back **verbatim**, and says what it is when it is
//! not the body. The `content` of an HTML `<meta>` field is read apart, as a
//! field of the document's properties. A text run's or an attribute value's
//! character references are decoded, and its [`MarkupSpan`] maps it back onto
//! the raw bytes.
//!
//! HTML is read leniently, in the [`HtmlVocabulary`] its [`MarkupConfig`]
//! brings: void elements, stray end tags, and bare `&` are tolerated.
//!
//! [`MarkupDocument`]: super::document::MarkupDocument
//! [`HtmlVocabulary`]: super::vocabulary::HtmlVocabulary
//! [`MarkupConfig`]: super::config::MarkupConfig

use std::ops::Range;

use elide_codec::extract::{ExtractedItem, FieldIds, Passage};
use elide_codec::string::ContextWords;
use elide_core::Result;
use elide_core::content::ContentClass;
use elide_core::entity::builtins;
use elide_core::modality::ResolvedHint;
use elide_core::modality::text::{SourceRef, Text, TextData, TextLocation};
use quick_xml::Reader;
use quick_xml::events::Event;

use super::address::{MarkupItem, MarkupSpan, SpanKind};
use super::config::MarkupConfig;
use super::meta::MetaField;
use super::reader::{EventSpans, configure, malformed_markup};
use super::sink::MarkupSink;
use super::tag::{AttributeSpan, start_tag, tag_name};
use super::vocabulary::HtmlVocabulary;

/// The items a markup document reads as.
pub(crate) struct MarkupItems {
    /// The body: text, attribute values, comments, and CDATA, in document
    /// order.
    pub(crate) body: Vec<MarkupItem>,
    /// The fields of the document's properties, one per `<meta>` field, named
    /// by the field (a name met again numbered, `keywords#2`) and labelled by
    /// what it holds.
    pub(crate) properties: Vec<MarkupItem>,
}

/// Extract the redactable markup items from `raw` under `config`, the
/// stretches `undisplayed` of `raw` (in order, disjoint) being content never
/// displayed.
pub(crate) fn build_items(
    raw: &str,
    config: MarkupConfig,
    undisplayed: &[Range<usize>],
) -> Result<MarkupItems> {
    MarkupParser::new(raw, config, undisplayed).run()
}

/// One streaming pass over a markup document. Owns the accumulating item stream
/// and the parse state (the open-element stack, the text-node records, and any
/// skipped-subtree region), so the per-event handlers are methods sharing
/// `self` rather than a function threading a half-dozen `&mut` locals.
struct MarkupParser<'a> {
    /// The document read.
    raw: &'a str,
    config: MarkupConfig,
    /// The stretches of `raw` never displayed, in order.
    undisplayed: &'a [Range<usize>],
    /// The growing item stream (offset kept in step by `MarkupSink::push`).
    items: MarkupSink,
    /// The fields of the document's properties.
    properties: Vec<MarkupItem>,
    /// The ids the fields read so far are named by.
    field_ids: FieldIds,
    /// Text-node records, kept with their engine-space span so a block element
    /// can hint its text with its siblings when it closes; none without block
    /// elements.
    text_items: Vec<TextRecord>,
    /// The open-element stack: each frame names the element and where its text
    /// children begin, so a block element can group them for sibling hints.
    stack: Vec<Frame>,
    /// A skipped subtree (an HTML `<style>` the caller does not scan) is
    /// opaque: while inside one, all content, text and any markup-like inner
    /// tags, is ignored until the *matching* close, so a nested element or a
    /// stray end tag cannot leak the body or pop early.
    skip: Option<SkipRegion>,
    /// The pending text run: its text and character reference events, which
    /// read as one value.
    run: Option<Range<usize>>,
    /// Whether the last text pushed opened a passage that is still open.
    in_passage: bool,
    /// What the open passage's text is, when it is not the body.
    passage_class: Option<ContentClass>,
    /// How many passages text has started, numbering each text record's.
    passages: usize,
    /// The attribute values and comments met inside the open passage, pushed
    /// once it ends so the passage's items stay contiguous.
    deferred: Vec<Deferred<'a>>,
}

impl<'a> MarkupParser<'a> {
    fn new(raw: &'a str, config: MarkupConfig, undisplayed: &'a [Range<usize>]) -> Self {
        Self {
            raw,
            config,
            undisplayed,
            items: MarkupSink::new(),
            properties: Vec::new(),
            field_ids: FieldIds::default(),
            text_items: Vec::new(),
            stack: Vec::new(),
            skip: None,
            run: None,
            in_passage: false,
            passage_class: None,
            passages: 0,
            deferred: Vec::new(),
        }
    }

    fn run(mut self) -> Result<MarkupItems> {
        let mut reader = Reader::from_str(self.raw);
        configure(reader.config_mut(), self.config.dialect());
        let mut spans = EventSpans::new(self.raw);
        loop {
            let event = reader.read_event().map_err(malformed_markup)?;
            let span = spans.next(reader.buffer_position());
            if let Event::Eof = event {
                return Ok(self.finish());
            }
            self.event(&event, span)?;
        }
    }

    /// Read the `event` at `span`.
    fn event(&mut self, event: &Event<'_>, span: Range<usize>) -> Result<()> {
        let config = self.config;
        if self.skipping(event)? {
            return Ok(());
        }
        // quick-xml splits a text run at each character reference; the run is
        // read whole once any other event ends it.
        if let Event::Text(_) | Event::GeneralRef(_) = event {
            self.run = Some(
                self.run
                    .take()
                    .map_or(span.clone(), |run| run.start..span.end),
            );
            return Ok(());
        }
        if let Some(run) = self.run.take() {
            self.text(run);
        }
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let tag = start_tag(self.raw, e, config.dialect())?;
                self.open_passage_element(&tag.name, span.clone());
                if let Some((field, value)) = tag.property {
                    self.property(field, value, span.clone());
                }
                for attr in tag.attributes {
                    let class = self.class(&attr.value, |html| {
                        html.attribute_class(&tag.name, attr.key, tag.input_type.as_deref())
                    });
                    self.push_or_defer(Deferred::Attribute(attr, class));
                }
                // A void element encloses nothing, though written as a start
                // tag: no end tag pops it.
                if let Event::Start(_) = event
                    && !config.is_void(&tag.name)
                {
                    self.open_element(tag.name, &tag.written, span);
                }
            }
            Event::End(e) => {
                let name = tag_name(e, self.raw, config.dialect())?;
                if config.bounds_passage(&name) {
                    self.end_passage();
                }
                self.close_element(&name);
            }
            Event::Comment(_) => self.push_or_defer(Deferred::Comment(span)),
            Event::CData(_) => self.cdata(span),
            _ => {}
        }
        Ok(())
    }

    /// Read what the end of the document leaves pending: the last text run, the
    /// open passage, and the elements left open (lenient HTML with unclosed
    /// blocks), whose gathered text is hinted too.
    fn finish(mut self) -> MarkupItems {
        if let Some(run) = self.run.take() {
            self.text(run);
        }
        self.end_passage();
        self.unwind_to(0);
        MarkupItems {
            body: self.items.into_items(),
            properties: self.properties,
        }
    }

    /// What the content read at `range` is when it is not the body: content
    /// never displayed, as the rebuild found it, else what `named` reads it as
    /// in the HTML vocabulary (a form field's value, alternative text). Hidden
    /// outranks the rest: a hidden input's value is undisplayed content.
    fn class(
        &self,
        range: &Range<usize>,
        named: impl FnOnce(&HtmlVocabulary) -> Option<ContentClass>,
    ) -> Option<ContentClass> {
        let after = self
            .undisplayed
            .partition_point(|stretch| stretch.start <= range.start);
        if after > 0 && range.end <= self.undisplayed[after - 1].end {
            return Some(ContentClass::Undisplayed);
        }
        named(self.config.vocabulary()?)
    }

    /// While inside a skipped subtree, track only that element's own open/close
    /// depth and swallow everything else. Returns whether `event` was consumed
    /// by the skip (the caller should `continue`).
    fn skipping(&mut self, event: &Event<'_>) -> Result<bool> {
        let (raw, dialect) = (self.raw, self.config.dialect());
        let Some(region) = &mut self.skip else {
            return Ok(false);
        };
        match event {
            Event::Start(e) if tag_name(e, raw, dialect)? == region.name => region.depth += 1,
            Event::End(e) if tag_name(e, raw, dialect)? == region.name => {
                region.depth -= 1;
                if region.depth == 0 {
                    self.skip = None;
                }
            }
            _ => {}
        }
        Ok(true)
    }

    /// Track the passage at the element `name` opening at `span`: a line break
    /// reads on in it as a separator, and an element that bounds a passage ends
    /// it.
    fn open_passage_element(&mut self, name: &str, span: Range<usize>) {
        if self.config.is_line_break(name) {
            if self.in_passage {
                self.items.push(
                    MarkupSpan::separator(span, "\n"),
                    Passage::Separator,
                    self.passage_class,
                );
            }
        } else if self.config.bounds_passage(name) {
            self.end_passage();
        }
    }

    /// End the open passage and push what was deferred inside it.
    fn end_passage(&mut self) {
        self.in_passage = false;
        for deferred in std::mem::take(&mut self.deferred) {
            self.push_deferred(deferred);
        }
    }

    /// Push `item`, or defer it while a passage is open.
    fn push_or_defer(&mut self, item: Deferred<'a>) {
        if self.in_passage {
            self.deferred.push(item);
        } else {
            self.push_deferred(item);
        }
    }

    /// Push an `item` that may be deferred.
    fn push_deferred(&mut self, item: Deferred<'_>) {
        match item {
            Deferred::Attribute(attr, class) => self.attribute(attr, class),
            Deferred::Comment(span) => self.comment(span),
        }
    }

    /// Push the body of the comment at `span`, a comment labelled as what its
    /// writer wrote, standing for the whole comment.
    fn comment(&mut self, span: Range<usize>) {
        let Some(inner) = strip(span.clone(), "<!--", "-->") else {
            return;
        };
        let address = MarkupSpan::comment(self.raw, inner).with_unit(span);
        let index = self
            .items
            .push(address, Passage::Start, Some(ContentClass::Comment));
        self.items
            .label(index, builtins::COMMUNICATIONS_CONTENT.to_ref());
    }

    /// Push the `content` `value` of a `<meta>` tag at `tag`, the `field` of
    /// the document's properties it is, standing for the whole tag.
    fn property(&mut self, field: MetaField, value: AttributeSpan<'_>, tag: Range<usize>) {
        let address = self
            .escaped(value.value, SpanKind::Attribute)
            .with_unit(tag);
        let value = address.read.clone();
        let mut item = ExtractedItem::new(address, value);
        item.id = Some(self.field_ids.next(&field.name));
        item.label = Some(field.label);
        self.properties.push(item);
    }

    /// Push a redactable attribute value, of `class` when it is not the body,
    /// as an item hinted by its attribute name (`ssn="123-45-6789"` → the
    /// value is boosted by `ssn`).
    fn attribute(&mut self, attr: AttributeSpan<'_>, class: Option<ContentClass>) {
        let span = self.escaped(attr.value, SpanKind::Attribute);
        let idx = self.items.push(span, Passage::Start, class);
        // Hint the value with its attribute name's location and context
        // words (the out-of-band context that boosts it). Strip any namespace
        // prefix (`ns:attr`) so the hint keys on the local name, as the
        // element path does.
        let local = attr.key.rsplit(':').next().unwrap_or(attr.key);
        self.items
            .hint(idx, source_hint(attr.name, local.context_words()));
    }

    /// Open the element `name`, `written` so in the source: enter a skipped
    /// subtree, or push a [`Frame`] whose name becomes the context hint for the
    /// element's text and CDATA children.
    fn open_element(&mut self, name: String, written: &str, span: Range<usize>) {
        if self.config.skips_body(&name) {
            self.skip = Some(SkipRegion { name, depth: 1 });
        } else {
            // The hint text is the element name split into context words,
            // computed from the name *as written* so a camelCase boundary
            // (`paymentCard` → `payment Card`) survives; `name` itself is
            // lowercased for tag matching and would lose that boundary.
            let hint = written.context_words();
            self.stack.push(Frame {
                name,
                hint,
                tag_span: span,
                text_start: self.text_items.len(),
            });
        }
    }

    /// Close the element named by an end tag. Well-formed XML always closes the
    /// top of the stack, but lenient HTML permits a stray `</div>` with no open
    /// `<div>`: popping unconditionally would then discard the *wrong* frame
    /// and strip the enclosing element-name hint from the following text (which
    /// can change context-gated detection). So match the name against the
    /// stack: ignore an end tag with no open counterpart, and otherwise unwind
    /// through the nearest matching frame, finalizing each block group closed
    /// on the way.
    fn close_element(&mut self, name: &str) {
        let Some(depth) = self.stack.iter().rposition(|frame| frame.name == name) else {
            // No matching open element: a stray end tag. Ignore it.
            return;
        };
        // Unwind every frame from the top down to (and including) the match,
        // an intervening unclosed inline element is closed implicitly here.
        self.unwind_to(depth);
    }

    /// Pop every frame above `depth`, hinting the text each block element
    /// gathered with its siblings.
    fn unwind_to(&mut self, depth: usize) {
        while self.stack.len() > depth {
            let frame = self.stack.pop().expect("frame above the matched depth");
            if self.config.is_block(&frame.name) {
                attach_sibling_hints(&self.text_items[frame.text_start..], &mut self.items);
            }
        }
    }

    /// Record a text node, hinted by its enclosing element's name (the markup
    /// counterpart of a JSON key or CSV header vouching for its value:
    /// `<paymentCard>4111…</paymentCard>` lets `paymentCard` boost the number).
    ///
    /// Text inside an open passage of what it is reads on in it, a
    /// whitespace-only node too (the space between two inline elements);
    /// whitespace-only text opens a passage only where the open one is of
    /// something else.
    fn text(&mut self, span: Range<usize>) {
        let span = self.escaped(span, SpanKind::Text);
        let blank = span.read.trim().is_empty();
        if blank && !self.in_passage {
            return;
        }
        let class = self.class(&span.range, |html| {
            html.text_class(&self.stack.last()?.name)
        });
        // Text reads on only in a passage of what it is.
        let passage = if self.in_passage && class == self.passage_class {
            Passage::Continue
        } else {
            self.passages += 1;
            Passage::Start
        };
        self.passage_class = class;
        if blank {
            self.items.push(span, passage, class);
            return;
        }
        self.in_passage = self.config.inline_passages();
        let engine = self.items.offset()..self.items.offset() + span.read.len();
        // Only HTML's block elements group text for sibling hints.
        let text = self
            .config
            .vocabulary()
            .is_some()
            .then(|| span.read.trim().to_owned());
        let item_index = self.items.push(span, passage, class);
        if let Some(hint) = self.enclosing_hint() {
            self.items.hint(item_index, hint);
        }
        if let Some(text) = text {
            self.text_items.push(TextRecord {
                item_index,
                engine,
                passage: self.passages,
                text,
            });
        }
    }

    /// The span of the escaped `kind` text at `range`, its references decoded.
    fn escaped(&self, range: Range<usize>, kind: SpanKind) -> MarkupSpan {
        MarkupSpan::escaped(self.raw, range, kind, self.config.references())
    }

    /// Record a CDATA body, hinted by its enclosing element name, CDATA is
    /// element content like a text node.
    fn cdata(&mut self, span: Range<usize>) {
        self.end_passage();
        if let Some(inner) = strip(span, "<![CDATA[", "]]>") {
            let class = self.class(&inner, |_| None);
            let span = MarkupSpan::cdata(self.raw, inner);
            let idx = self.items.push(span, Passage::Start, class);
            if let Some(hint) = self.enclosing_hint() {
                self.items.hint(idx, hint);
            }
        }
    }

    /// The enclosing element's name as a located context hint, if inside one:
    /// located at the start tag, carrying the element name split into context
    /// words (`paymentCard` → `payment Card`) so a keyword matches on a word
    /// boundary.
    fn enclosing_hint(&self) -> Option<ResolvedHint<Text>> {
        let frame = self.stack.last()?;
        Some(source_hint(frame.tag_span.clone(), frame.hint.clone()))
    }
}

/// A context hint carrying `text` (the context words of a labelling name),
/// located at `range` of the source. The range is a raw *source* range, not a
/// decoded one, so the hint is a source-only location: a consumer resolves it
/// against the source bytes, never the extracted value.
fn source_hint(range: Range<usize>, text: String) -> ResolvedHint<Text> {
    let location = TextLocation::marked_source(SourceRef::new(range));
    ResolvedHint::new(location, TextData::new(text))
}

/// A text node's place in the item stream, its engine-space span, and its
/// trimmed text, the raw material for the sibling hints its block group gives
/// it when the group closes.
struct TextRecord {
    item_index: usize,
    engine: Range<usize>,
    /// The number of the passage the text is in.
    passage: usize,
    text: String,
}

/// An item met inside an open passage, pushed once the passage ends.
enum Deferred<'a> {
    /// An attribute value, and what it is when it is not the body.
    Attribute(AttributeSpan<'a>, Option<ContentClass>),
    /// The comment at a span.
    Comment(Range<usize>),
}

/// An open element on the parse stack.
struct Frame {
    name: String,
    /// The element name as context words (`paymentCard` → `payment Card`),
    /// pre-computed from the original-case local name at open time; the hint
    /// text attached to the element's content.
    hint: String,
    /// Source span of this element's start tag (`<name …>`), used as the
    /// location of the element-name hint attached to the element's text.
    tag_span: Range<usize>,
    text_start: usize,
}

/// The active skipped subtree: the element whose body is opaque, and the open
/// depth of that same element name, so a nested element of the same name (or a
/// stray close) resolves to the matching close.
struct SkipRegion {
    name: String,
    depth: usize,
}

/// Narrow `span` by its `open`/`close` delimiters, returning the inner range.
fn strip(span: Range<usize>, open: &str, close: &str) -> Option<Range<usize>> {
    let start = span.start.checked_add(open.len())?;
    let end = span.end.checked_sub(close.len())?;
    (start <= end).then_some(start..end)
}

/// Cap on block-group size for sibling hints. The fan-out is one hint per pair
/// of records, so a pathological block with thousands of text runs would emit
/// millions of hints. Context boosting adds little once a group is this large
/// (the sentence-fragment case it targets has a handful of runs), so a bigger
/// group is left un-hinted rather than risk quadratic blow-up.
const MAX_SIBLING_HINT_GROUP: usize = 64;

/// Give each text record in a block group one hint per record of the group in
/// another passage, located at that sibling's engine-space span: the context a
/// boost points back at when a label and its value sit in separate passages of
/// one block (`<td>Card number<p>4111…</p></td>`). A sibling in the record's
/// own passage is already in its chunk, so it adds no hint.
///
/// The hints are appended to the item's, after its enclosing element-name hint.
fn attach_sibling_hints(group: &[TextRecord], items: &mut MarkupSink) {
    if group.len() < 2 || group.len() > MAX_SIBLING_HINT_GROUP {
        return;
    }
    for record in group {
        for sibling in group.iter().filter(|s| s.passage != record.passage) {
            let location = TextLocation::inline(sibling.engine.clone());
            let hint = ResolvedHint::new(location, TextData::new(sibling.text.clone()));
            items.hint(record.item_index, hint);
        }
    }
}

#[cfg(test)]
mod tests {
    use elide_codec::Stream;
    use elide_codec::extract::ExtractStream;
    use elide_core::modality::Chunk;

    use super::*;
    use crate::engine::test_util::{hint_texts, stream, values};
    #[cfg(feature = "html")]
    use crate::engine::vocabulary::HTML;

    fn xml(raw: &str) -> ExtractStream<MarkupSpan> {
        stream(raw, MarkupConfig::Xml)
    }

    #[cfg(feature = "html")]
    fn html(raw: &str) -> ExtractStream<MarkupSpan> {
        stream(raw, MarkupConfig::Html(&HTML))
    }

    /// The first chunk a stream yields.
    fn first_chunk(h: &ExtractStream<MarkupSpan>) -> Chunk<Text> {
        h.chunks().unwrap().into_iter().next().expect("one chunk")
    }

    #[test]
    fn the_element_name_hints_its_text() {
        // `<paymentCard>` should reach its text as a `payment Card` hint, so a
        // context keyword (`card`) can boost the value inside, the markup
        // counterpart of a JSON key or CSV header vouching for its value.
        let chunk = first_chunk(&xml("<paymentCard>4111 1111 1111 1111</paymentCard>"));
        assert_eq!(chunk.data.as_str(), "4111 1111 1111 1111");
        let hints = hint_texts(&chunk);
        assert!(
            hints.iter().any(|hint| hint == "payment Card"),
            "expected a `payment Card` element-name hint, got {hints:?}",
        );
    }

    #[test]
    fn an_attribute_value_is_hinted_by_its_name() {
        // `ssn="123-45-6789"` reaches its value as an `ssn` hint located at the
        // attribute name, so a context keyword can boost the value. This also
        // pins that the name's source span resolves (the hint text and location
        // both come from slicing the source at the name).
        let raw = r#"<r paymentCard="4111 1111 1111 1111"/>"#;
        let chunk = first_chunk(&xml(raw));
        assert_eq!(chunk.data.as_str(), "4111 1111 1111 1111");
        let hint = chunk.hints.first().expect("attribute-name hint present");
        // The name is split into context words for word-boundary matching.
        assert_eq!(hint.data.as_str(), "payment Card");
        // A raw-source location (not a decoded range), pointing at the attribute
        // name in the source: a consumer resolves it against the source bytes.
        assert!(
            hint.hint.location.range().is_none(),
            "source-only, no decoded range"
        );
        let refs = hint.hint.location.source_refs();
        assert_eq!(refs.len(), 1);
        assert_eq!(&raw[refs[0].range.clone()], "paymentCard");
    }

    #[test]
    fn a_namespaced_attribute_hint_keys_on_the_local_name() {
        // A namespace prefix (`c:ssn`) is stripped so the hint keys on the local
        // name, matching how the element path uses the local name.
        let chunk = first_chunk(&xml(r#"<r c:ssn="123-45-6789"/>"#));
        assert_eq!(hint_texts(&chunk), ["ssn"]);
    }

    #[test]
    fn a_leading_bom_does_not_shift_extracted_text() {
        // quick-xml reports positions past a leading BOM; the extractor must add
        // it back so the streamed text is exact (not shifted into garbage) and a
        // recognizer can match it.
        let vs = values(&xml(
            "\u{feff}<?xml version=\"1.0\"?><r>alice@example.com</r>",
        ));
        assert!(
            vs.iter().any(|v| v == "alice@example.com"),
            "BOM shifted the extracted text: {vs:?}"
        );
    }

    #[test]
    fn stream_yields_text_comment_cdata_and_attributes() {
        // The four redactable item kinds our parser surfaces from one document:
        // element text, an attribute value, a comment body, and a CDATA payload.
        let raw =
            r#"<root id="A1"><name>Alice</name><!-- c --><data><![CDATA[secret]]></data></root>"#;
        let vs = values(&xml(raw));
        assert!(vs.iter().any(|v| v == "Alice"), "text: {vs:?}");
        assert!(vs.iter().any(|v| v == " c "), "comment: {vs:?}");
        assert!(vs.iter().any(|v| v == "secret"), "cdata: {vs:?}");
        assert!(vs.iter().any(|v| v == "A1"), "attr: {vs:?}");
    }

    #[cfg(feature = "html")]
    #[test]
    fn skipped_body_stays_opaque_through_nested_and_stray_markup() {
        // Our skip-region depth tracking: a skipped body is opaque, so nested
        // markup-like tags and a stray end tag inside it must not leak its text
        // or pop the skip early.
        let cases = [
            // Nested element inside the skipped style.
            r#"<p>ok</p><style>a { } <b>alice@example.com</b> b { }</style><p>after</p>"#,
            // Stray end tag inside the skipped style.
            r#"<p>ok</p><style>a { } </div> alice@example.com</style><p>after</p>"#,
            // Nested same-name element: the inner </style> must not end the skip
            // before the outer content is consumed.
            r#"<p>ok</p><style>x<style>alice@example.com</style>y</style><p>after</p>"#,
        ];
        for raw in cases {
            let vs = values(&html(raw));
            assert!(
                !vs.iter().any(|v| v.contains("alice@example.com")),
                "skipped body leaked for {raw:?}: {vs:?}"
            );
            // The surrounding text is still seen and the skip closed cleanly.
            assert!(vs.iter().any(|v| v == "ok"), "pre-text missing: {raw:?}");
            assert!(
                vs.iter().any(|v| v == "after"),
                "post-text missing: {raw:?}"
            );
        }
    }

    #[cfg(feature = "html")]
    #[test]
    fn html_text_reads_on_across_inline_elements_until_a_block() {
        let raw = concat!(
            "<div><p>Contact <b>jane.roe@</b>example.com <a href=\"tel:x\">now</a><br>Rack 7</p>",
            "<p>Next</p></div>",
        );
        assert_eq!(
            values(&html(raw)),
            ["Contact jane.roe@example.com now\nRack 7", "tel:x", "Next"],
            "the passage is unbroken, and the link's attribute follows it",
        );
    }

    #[test]
    fn xml_reads_each_text_node_as_its_own_passage() {
        let h = xml("<name><first>Jane</first><last>Roe</last></name>");
        assert_eq!(values(&h), ["Jane", "Roe"]);
    }

    #[cfg(feature = "html")]
    #[test]
    fn a_stray_end_tag_does_not_pop_the_wrong_frame() {
        // Lenient parsing emits an `End(div)` for a `</div>` with no open
        // `<div>`. Popping unconditionally would discard the still-open
        // `<paymentCard>` frame, stripping the element-name hint from the text
        // that follows, which can change context-gated detection. The stray
        // end tag must be ignored so the following number keeps its hint.
        let raw = "<paymentCard>4111 <b>1111</b></div> 1111 1111</paymentCard>";
        let h = html(raw);
        // The text after the stray `</div>` must still carry the
        // `payment Card` element-name hint.
        let hinted = h.chunks().unwrap().iter().any(|chunk| {
            chunk.data.as_str().contains("1111 1111")
                && hint_texts(chunk).iter().any(|hint| hint == "payment Card")
        });
        assert!(
            hinted,
            "text after a stray </div> lost its enclosing paymentCard hint"
        );
    }
}
