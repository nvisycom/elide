//! [`items`]: the markup a rebuild recorded, in order, as extracted items.
//!
//! Each item (a text run, an attribute value, a comment body, a CDATA payload)
//! records the span it was read from, so the [`Document`] can splice a changed
//! value back, and says what it is when it is not the body. A field of the
//! document's properties is read apart. A text run's or an attribute value's
//! character references are decoded, and its [`MarkupSpan`] maps it back onto
//! the raw bytes.
//!
//! The [`ItemBuilder`] groups the [`Markup`] it is fed into passages and hints.
//!
//! [`Document`]: super::document::Document

use std::ops::Range;

use elide_codec::extract::Passage;
#[cfg(feature = "html")]
use elide_codec::extract::{ExtractedItem, FieldIds};
use elide_codec::string::ContextWords;
use elide_core::content::ContentClass;
#[cfg(feature = "html")]
use elide_core::entity::LabelRef;
use elide_core::entity::builtins;
use elide_core::modality::ResolvedHint;
use elide_core::modality::text::{SourceRef, Text, TextData, TextLocation};

use super::Dialect;
use super::address::{MarkupItem, MarkupSpan};
use super::escape::SpanKind;
use super::markup::{Markup, local_name};
use super::reading::Reading;
use super::sink::MarkupSink;

/// The items a markup document reads as.
pub(super) struct MarkupItems {
    /// The body: text, attribute values, comments, and CDATA, in document
    /// order.
    pub(super) body: Vec<MarkupItem>,
    /// The fields of the document's properties, each named by its field (a
    /// name met again numbered, `keywords#2`) and labelled by what it holds.
    pub(super) properties: Vec<MarkupItem>,
}

/// Extract the redactable items from the `D` document `raw` a rebuild wrote as
/// `markup` records.
pub(super) fn items<D: Dialect>(raw: &str, markup: Vec<Markup>) -> MarkupItems {
    let mut builder = ItemBuilder::new(D::READING);
    let escaped = |range, kind| MarkupSpan::escaped(raw, range, kind, D::REFERENCES);
    let mut records = markup.into_iter().peekable();
    while let Some(record) = records.next() {
        match record {
            Markup::Open { name, tag, void } => {
                let mut attributes = Vec::new();
                while let Some(Markup::Attribute { name, value, class }) =
                    records.next_if(|record| matches!(record, Markup::Attribute { .. }))
                {
                    // The hint keys on the local name, as the element path
                    // does.
                    let hint = local_name(&raw[name.clone()]).context_words();
                    attributes.push(AttributeItem {
                        value: escaped(value, SpanKind::Attribute),
                        name,
                        hint,
                        class,
                    });
                }
                builder.start(&name, tag.clone(), attributes);
                if !void {
                    builder.open_element(name, tag);
                }
            }
            Markup::Close => builder.end(),
            Markup::Text { range, class } => builder.text(escaped(range, SpanKind::Text), class),
            Markup::Comment { inner, unit } => {
                builder.comment(MarkupSpan::comment(raw, inner).with_unit(unit));
            }
            #[cfg(feature = "xml")]
            Markup::Cdata { inner } => builder.cdata(MarkupSpan::cdata(raw, inner)),
            #[cfg(feature = "html")]
            Markup::Property {
                name,
                label,
                value,
                unit,
            } => {
                let value = escaped(value, SpanKind::Attribute).with_unit(unit);
                builder.property(&name, label, value);
            }
            // An attribute is read with the tag it follows.
            Markup::Attribute { .. } => {}
        }
    }
    builder.finish()
}

/// An attribute value to push: its span, where its name is and the context
/// words of its local name, and what it is when it is not the body.
struct AttributeItem {
    value: MarkupSpan,
    name: Range<usize>,
    hint: String,
    class: Option<ContentClass>,
}

/// The item stream a document's markup, fed in order, reads as. Owns the
/// accumulating items and the state that groups them (the open elements, the
/// text records, the open passage).
struct ItemBuilder {
    reading: Reading,
    /// The growing item stream (offset kept in step by `MarkupSink::push`).
    items: MarkupSink,
    /// The fields of the document's properties.
    properties: Vec<MarkupItem>,
    /// The ids the fields read so far are named by.
    #[cfg(feature = "html")]
    field_ids: FieldIds,
    /// Text-node records, kept with their engine-space span so a block element
    /// can hint its text with its siblings when it closes; none without block
    /// elements.
    text_items: Vec<TextRecord>,
    /// The open-element stack: each frame names the element and where its text
    /// children begin, so a block element can group them for sibling hints.
    stack: Vec<Frame>,
    /// Whether the last text pushed opened a passage that is still open.
    in_passage: bool,
    /// What the open passage's text is, when it is not the body.
    passage_class: Option<ContentClass>,
    /// How many passages text has started, numbering each text record's.
    passages: usize,
    /// The attribute values and comments met inside the open passage, pushed
    /// once it ends so the passage's items stay contiguous.
    deferred: Vec<Deferred>,
}

impl ItemBuilder {
    fn new(reading: Reading) -> Self {
        Self {
            reading,
            items: MarkupSink::new(),
            properties: Vec::new(),
            #[cfg(feature = "html")]
            field_ids: FieldIds::default(),
            text_items: Vec::new(),
            stack: Vec::new(),
            in_passage: false,
            passage_class: None,
            passages: 0,
            deferred: Vec::new(),
        }
    }

    /// Read what the end of the document leaves pending: the open passage, and
    /// the elements left open, whose gathered text is hinted too.
    fn finish(mut self) -> MarkupItems {
        self.end_passage();
        while !self.stack.is_empty() {
            self.end();
        }
        MarkupItems {
            body: self.items.into_items(),
            properties: self.properties,
        }
    }

    /// Read the start tag at `tag` of the element `name`, with `attributes`;
    /// one that encloses anything is then opened with [`open_element`].
    ///
    /// [`open_element`]: Self::open_element
    fn start(&mut self, name: &str, tag: Range<usize>, attributes: Vec<AttributeItem>) {
        self.open_passage_element(name, tag);
        for attribute in attributes {
            self.push_or_defer(Deferred::Attribute(attribute));
        }
    }

    /// Read the end of the element last opened, hinting the text a block
    /// element gathered with its siblings.
    fn end(&mut self) {
        let Some(frame) = self.stack.pop() else {
            return;
        };
        if self.reading.bounds_passage(&frame.name) {
            self.end_passage();
        }
        if self.reading.is_block(&frame.name) {
            attach_sibling_hints(&self.text_items[frame.text_start..], &mut self.items);
        }
    }

    /// Track the passage at the element `name` opening at `span`: a line break
    /// reads on in it as a separator, and an element that bounds a passage ends
    /// it.
    fn open_passage_element(&mut self, name: &str, span: Range<usize>) {
        if self.reading.is_line_break(name) {
            if self.in_passage {
                self.items.push(
                    MarkupSpan::separator(span, "\n"),
                    Passage::Separator,
                    self.passage_class,
                );
            }
        } else if self.reading.bounds_passage(name) {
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
    fn push_or_defer(&mut self, item: Deferred) {
        if self.in_passage {
            self.deferred.push(item);
        } else {
            self.push_deferred(item);
        }
    }

    /// Push an `item` that may be deferred.
    fn push_deferred(&mut self, item: Deferred) {
        match item {
            Deferred::Attribute(attribute) => self.attribute(attribute),
            Deferred::Comment(span) => {
                let index = self
                    .items
                    .push(span, Passage::Start, Some(ContentClass::Comment));
                self.items
                    .label(index, builtins::COMMUNICATIONS_CONTENT.to_ref());
            }
        }
    }

    /// Read the comment body `span`, a comment labelled as what its writer
    /// wrote, standing for the whole comment.
    fn comment(&mut self, span: MarkupSpan) {
        self.push_or_defer(Deferred::Comment(span));
    }

    /// Push the `value` of the field `name` of the document's properties,
    /// `label` saying what it is, standing for the markup that writes it.
    #[cfg(feature = "html")]
    fn property(&mut self, name: &str, label: LabelRef, value: MarkupSpan) {
        let read = value.read.clone();
        let mut item = ExtractedItem::new(value, read);
        item.id = Some(self.field_ids.next(name));
        item.label = Some(label);
        self.properties.push(item);
    }

    /// Push a redactable attribute value, of its class when it is not the
    /// body, as an item hinted by its attribute name (`ssn="123-45-6789"` →
    /// the value is boosted by `ssn`). A blank value has nothing to redact.
    fn attribute(&mut self, attribute: AttributeItem) {
        if attribute.value.read.trim().is_empty() {
            return;
        }
        let idx = self
            .items
            .push(attribute.value, Passage::Start, attribute.class);
        self.items
            .hint(idx, source_hint(attribute.name, attribute.hint));
    }

    /// Open the element `name`, its start tag at `span`: push a [`Frame`]
    /// whose name becomes the context hint for the element's text and CDATA
    /// children.
    fn open_element(&mut self, name: String, span: Range<usize>) {
        // The hint text is the element name split into context words, from
        // the name as written so a camelCase boundary (`paymentCard` →
        // `payment Card`) survives.
        let hint = name.context_words();
        self.stack.push(Frame {
            name,
            hint,
            tag_span: span,
            text_start: self.text_items.len(),
        });
    }

    /// Record a text node of `class` when it is not the body, hinted by its
    /// enclosing element's name (the markup counterpart of a JSON key or CSV
    /// header vouching for its value: `<paymentCard>4111…</paymentCard>` lets
    /// `paymentCard` boost the number).
    ///
    /// Text inside an open passage of what it is reads on in it, a
    /// whitespace-only node too (the space between two inline elements);
    /// whitespace-only text opens a passage only where the open one is of
    /// something else.
    fn text(&mut self, span: MarkupSpan, class: Option<ContentClass>) {
        let blank = span.read.trim().is_empty();
        if blank && !self.in_passage {
            return;
        }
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
        self.in_passage = self.reading.inline;
        let engine = self.items.offset()..self.items.offset() + span.read.len();
        // Only HTML's block elements group text for sibling hints.
        let text = self.reading.inline.then(|| span.read.trim().to_owned());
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

    /// Record a CDATA body, hinted by its enclosing element name, CDATA is
    /// element content like a text node.
    #[cfg(feature = "xml")]
    fn cdata(&mut self, span: MarkupSpan) {
        self.end_passage();
        let idx = self.items.push(span, Passage::Start, None);
        if let Some(hint) = self.enclosing_hint() {
            self.items.hint(idx, hint);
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
enum Deferred {
    /// An attribute value.
    Attribute(AttributeItem),
    /// A comment body.
    Comment(MarkupSpan),
}

/// An open element on the parse stack.
struct Frame {
    /// Its name as written.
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
    use elide_core::modality::Chunk;
    use elide_core::modality::text::{Text, TextReplacement};

    use crate::engine::test_util::{Doc, TestDialect, chunk_where, hint_texts, replace};

    /// The first chunk `raw` reads as.
    fn first_chunk(raw: &str) -> Chunk<Text> {
        chunk_where(&Doc::new::<TestDialect>(raw), |_| true)
    }

    #[test]
    fn the_element_name_hints_its_text() {
        // `<paymentCard>` reaches its text as a `payment Card` hint, so a
        // context keyword (`card`) can boost the value inside, the markup
        // counterpart of a JSON key or CSV header vouching for its value.
        let chunk = first_chunk("<paymentCard>4111 1111 1111 1111</paymentCard>");
        assert_eq!(chunk.data.as_str(), "4111 1111 1111 1111");
        assert_eq!(hint_texts(&chunk), ["payment Card"]);
    }

    #[test]
    fn an_attribute_value_is_hinted_by_its_name() {
        // `paymentCard="…"` reaches its value as a `payment Card` hint located
        // at the attribute name, so a context keyword can boost the value.
        let raw = r#"<r paymentCard="4111 1111 1111 1111"/>"#;
        let chunk = first_chunk(raw);
        assert_eq!(chunk.data.as_str(), "4111 1111 1111 1111");
        let hint = chunk.hints.first().expect("attribute-name hint present");
        // The name is split into context words for word-boundary matching.
        assert_eq!(hint.data.as_str(), "payment Card");
        // A raw-source location (not a decoded range), pointing at the
        // attribute name in the source: a consumer resolves it against the
        // source bytes.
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
        // A namespace prefix (`c:ssn`) is stripped so the hint keys on the
        // local name, matching how the element path uses the local name.
        let chunk = first_chunk(r#"<r c:ssn="123-45-6789"/>"#);
        assert_eq!(hint_texts(&chunk), ["ssn"]);
    }

    #[tokio::test]
    async fn character_references_read_decoded_and_untouched_ones_keep_their_spelling() {
        let raw = "<r><n>Write to jane&#46;roe&#64;example.com &amp; A&#x26;B</n></r>";
        let mut doc = Doc::new::<TestDialect>(raw);
        // The run reads decoded, as one chunk.
        chunk_where(&doc, |text| text == "Write to jane.roe@example.com & A&B");
        replace(
            &mut doc,
            "jane.roe@example.com",
            TextReplacement::replaced("[EMAIL]"),
        )
        .await;
        assert_eq!(
            doc.encoded(),
            "<r><n>Write to [EMAIL] &amp; A&#x26;B</n></r>"
        );
    }

    #[tokio::test]
    async fn an_attribute_value_reads_decoded_and_a_replacement_is_escaped() {
        let raw = r#"<r><a href="mailto:jane&#64;example.com">x</a><n>Tom</n></r>"#;
        let mut doc = Doc::new::<TestDialect>(raw);
        for (needle, replacement) in [("jane@example.com", "[EMAIL]"), ("Tom", "<\"name\" & co>")] {
            replace(&mut doc, needle, TextReplacement::replaced(replacement)).await;
        }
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
        let mut doc = Doc::new::<TestDialect>(raw);
        for (needle, replacement) in [("jane@example.com", "[EMAIL]"), ("+14155550142", "[PHONE]")]
        {
            replace(&mut doc, needle, TextReplacement::replaced(replacement)).await;
        }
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
        let doc = Doc::new::<TestDialect>("<r>jane%40example.com</r>");
        chunk_where(&doc, |text| text == "jane%40example.com");
    }
}
