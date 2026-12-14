//! Writing the tree back: what it keeps, classed, as canonical HTML.
//!
//! One walk decides each node from what is inherited down the tree (whether it
//! is displayed, whether its text is read) and the allowlist, writes what is
//! kept, and records each text, attribute value, comment, and `<meta>` field
//! written, with its class and where it was read from.

use std::ops::Range;

use elide_codec::content::Charset;
use elide_core::content::{ContentClass, EffectiveContentPolicy};
use elide_core::{Error, Result};
use html5ever::{LocalName, local_name};

use super::allow::{self, Attribute, Element as Verdict, Space, Tag, Visibility};
use super::dom::{
    Attr, DOCUMENT, Data, Doctype, Dom, Element, MAX_DEPTH, NodeId, Parsed, Structure, Text,
    Written, too_deep,
};
use super::meta::PropertyField;
use super::url::css_loads_remote;
use crate::engine::Rules;
use crate::engine::escape::SpanKind;
use crate::engine::markup::Markup;
use crate::engine::output::{BOM, Mode, Output};
use crate::references::{CharacterReferences, decoded_chars};

/// The `type`s of an `<input>` that is a button, whose `value` is the label it
/// shows rather than data entered.
const BUTTON_TYPES: &[&str] = &["button", "reset", "submit"];

/// Write `parsed` as `rules` keep it, recording what `mode` says.
pub(super) fn write(rules: Rules<'_>, parsed: &Parsed<'_>, mode: Mode) -> Result<Output> {
    let mut writer = Writer {
        dom: &parsed.dom,
        written: parsed.written,
        source: parsed.source,
        policy: rules.policy,
        charset: rules.charset,
        out: Output::new(mode, parsed.source.len()),
    };
    if parsed.source.starts_with(BOM) {
        writer
            .out
            .copy(&parsed.source[..BOM.len_utf8()], 0..BOM.len_utf8());
    }
    writer.walk()?;
    Ok(writer.out)
}

/// What is inherited down the tree.
#[derive(Debug, Clone, Copy, Default)]
struct Inherited {
    /// Whether it is never displayed.
    hidden: bool,
    /// Whether it is in a style sheet, whose markup is never read: none of it
    /// is recorded but for a `<meta>` field.
    unread: bool,
}

/// What a node is written as.
enum Decision<'a> {
    /// Left out, recorded as content of a class.
    Skip(Option<ContentClass>),
    Doctype(&'a Doctype),
    Comment(&'a str),
    Text(&'a Text),
    Element(Kept<'a>),
}

/// An element kept.
struct Kept<'a> {
    tag: Tag<'a>,
    /// What its content inherits.
    inside: Inherited,
    /// Whether its tags and attributes are recorded: it is read.
    recorded: bool,
    /// The field of the document's properties its `content` is, for a
    /// `<meta>`.
    field: Option<PropertyField>,
}

/// How an attribute kept is written, and what is recorded of it.
enum Value {
    /// Its name alone.
    Bare,
    /// With its value, which is no item.
    Plain,
    /// With its value, an item of its class when it is not the body.
    Item(Option<ContentClass>),
    /// With its value, the field of the document's properties it is.
    Field(PropertyField),
}

/// How an element's text is written.
#[derive(Debug, Clone, Copy)]
enum Content {
    /// As it is, never an item: an HTML style sheet.
    Raw,
    /// Escaped, an item of `class` when it is not the body, unless `unread`,
    /// and a line feed a browser drops after the start tag written before it
    /// first when `leading_lf`.
    Escaped {
        class: Option<ContentClass>,
        unread: bool,
        leading_lf: bool,
    },
}

/// An element open in the walk.
struct Frame {
    /// The child to write next.
    next: Option<NodeId>,
    inherited: Inherited,
    content: Content,
    /// Its end tag's name, if written; none for the document.
    end_tag: Option<LocalName>,
    /// Whether its end is recorded: it is an element, and read.
    recorded: bool,
}

/// Where a value read lies in the source it was placed in.
enum Read {
    /// It is all of it.
    Whole(Range<usize>),
    /// It starts it.
    Start(Range<usize>),
    /// It ends it.
    End(Range<usize>),
}

struct Writer<'a> {
    dom: &'a Dom,
    written: Written,
    source: &'a str,
    policy: EffectiveContentPolicy,
    charset: &'a Charset,
    out: Output,
}

impl<'a> Writer<'a> {
    fn walk(&mut self) -> Result<()> {
        let mut stack = vec![Frame {
            next: self.dom.first_child(DOCUMENT),
            inherited: Inherited::default(),
            content: Content::Escaped {
                class: None,
                unread: false,
                leading_lf: false,
            },
            end_tag: None,
            recorded: false,
        }];
        while let Some(frame) = stack.last_mut() {
            let Some(id) = frame.next else {
                let frame = stack.pop().expect("a frame");
                if let Some(name) = frame.end_tag {
                    self.out.text.push_str("</");
                    self.out.text.push_str(&name);
                    self.out.text.push('>');
                }
                if frame.recorded {
                    self.out.mark(Markup::Close);
                }
                continue;
            };
            frame.next = self.dom.next_sibling(id);
            let (inherited, content) = (frame.inherited, frame.content);
            let decision = self.decide(id, inherited);
            if !matches!(decision, Decision::Skip(_))
                && let Content::Escaped { leading_lf, .. } = &mut frame.content
            {
                *leading_lf = false;
            }
            match decision {
                Decision::Skip(class) => {
                    if let Some(class) = class {
                        self.out.record(class);
                    }
                }
                Decision::Doctype(doctype) => self.doctype(doctype)?,
                Decision::Comment(text) => {
                    let record = self.comment(text)?;
                    if !inherited.unread {
                        self.out.mark(record);
                    }
                }
                Decision::Text(text) => self.text(text, content)?,
                Decision::Element(kept) => {
                    // The stack holds the document and each element around
                    // this one.
                    if stack.len() > MAX_DEPTH {
                        return Err(too_deep());
                    }
                    if let Some(frame) = self.element(id, kept)? {
                        stack.push(frame);
                    }
                }
            }
        }
        Ok(())
    }

    /// What the node `id`, under `inherited`, is written as.
    fn decide(&self, id: NodeId, inherited: Inherited) -> Decision<'a> {
        match self.dom.data(id) {
            Data::Document | Data::Fragment => Decision::Skip(None),
            Data::Doctype(doctype) => Decision::Doctype(doctype),
            Data::Text(text) => Decision::Text(text),
            // A conditional comment is markup an old browser runs, whatever the
            // policy does with comments.
            Data::Comment(text) if is_conditional(text) => {
                Decision::Skip(Some(ContentClass::Script))
            }
            Data::Comment(_) if !self.policy.keeps(ContentClass::Comment) => {
                Decision::Skip(Some(ContentClass::Comment))
            }
            Data::Comment(text) => Decision::Comment(text),
            Data::Element(element) => self.decide_element(id, element, inherited),
        }
    }

    /// What the element `id` is written as.
    fn decide_element(
        &self,
        id: NodeId,
        element: &'a Element,
        inherited: Inherited,
    ) -> Decision<'a> {
        let Some(tag) = Tag::of(element) else {
            return Decision::Skip(Some(ContentClass::ApplicationData));
        };
        let visibility = allow::visibility(&tag);
        if !visibility.kept(self.policy) {
            return Decision::Skip(Some(ContentClass::Undisplayed));
        }
        let field = match allow::element(&tag, self.policy) {
            Verdict::Drop(class) => return Decision::Skip(Some(class)),
            Verdict::Keep(field) => field,
        };
        // A style sheet that loads from a server goes whole.
        let style = element.name.local == local_name!("style");
        if style && css_loads_remote(&self.text_content(id)) {
            return Decision::Skip(Some(ContentClass::Link));
        }
        Decision::Element(Kept {
            tag,
            inside: Inherited {
                hidden: inherited.hidden || visibility != Visibility::Shown,
                unread: inherited.unread || style,
            },
            recorded: !inherited.unread,
            field,
        })
    }

    /// The text of everything inside `id`.
    fn text_content(&self, id: NodeId) -> String {
        self.dom
            .descendants(id)
            .filter_map(|node| match self.dom.data(node) {
                Data::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Where the children of `id` are: a template's contents' children.
    fn children_of(&self, id: NodeId) -> Option<NodeId> {
        let contents = self.dom.element(id).and_then(|element| element.contents);
        self.dom.first_child(contents.unwrap_or(id))
    }

    /// The first of `first` and its siblings written, under `inherited`.
    fn first_written(&self, first: Option<NodeId>, inherited: Inherited) -> Option<Decision<'a>> {
        self.dom
            .siblings(first)
            .map(|id| self.decide(id, inherited))
            .find(|decision| !matches!(decision, Decision::Skip(_)))
    }

    /// Whether the document's `structure` element `id`, with no attribute
    /// written, leaves its tags out as a browser lets it: its source wrote
    /// neither, and a browser implies them where they would be (WHATWG HTML
    /// §13.1.2.4).
    fn omits(&self, id: NodeId, structure: Structure, inside: Inherited) -> bool {
        // Only the document's own: one in a template is no such element.
        let parent = self.dom.parent(id);
        let root = match structure {
            Structure::Html => parent,
            Structure::Head | Structure::Body => parent.and_then(|html| self.dom.parent(html)),
        };
        if self.written.has(structure) || root != Some(DOCUMENT) {
            return false;
        }
        let first = self.first_written(self.dom.first_child(id), inside);
        let after = self.first_written(self.dom.next_sibling(id), inside);
        let is_comment = |found: &Option<Decision<'_>>| matches!(found, Some(Decision::Comment(_)));
        let starts_blank = |found: &Option<Decision<'_>>| match found {
            Some(Decision::Text(text)) => text.text.starts_with(|c: char| c.is_ascii_whitespace()),
            _ => false,
        };
        match structure {
            Structure::Html => !is_comment(&first) && !is_comment(&after),
            Structure::Head => {
                matches!(first, None | Some(Decision::Element(_)))
                    && !starts_blank(&after)
                    && !is_comment(&after)
            }
            Structure::Body => {
                let into_head = matches!(&first, Some(Decision::Element(kept))
                    if kept.tag.space == Space::Html && moves_into_head(&kept.tag.element.name.local));
                !starts_blank(&first) && !is_comment(&first) && !into_head && !is_comment(&after)
            }
        }
    }

    /// Write the document type `doctype`.
    fn doctype(&mut self, doctype: &Doctype) -> Result<()> {
        let out = &mut self.out.text;
        out.push_str("<!DOCTYPE");
        if !doctype.name.is_empty() {
            out.push(' ');
            out.push_str(&doctype.name);
        }
        let (public_id, system_id) = (&doctype.public_id, &doctype.system_id);
        if !public_id.is_empty() {
            out.push_str(" PUBLIC ");
            quoted(out, public_id)?;
            if !system_id.is_empty() {
                out.push(' ');
                quoted(out, system_id)?;
            }
        } else if !system_id.is_empty() {
            out.push_str(" SYSTEM ");
            quoted(out, system_id)?;
        }
        out.push('>');
        Ok(())
    }

    /// Write the comment `text`, and what it is recorded as.
    fn comment(&mut self, text: &str) -> Result<Markup> {
        if let Some(c) = text.chars().find(|&c| !self.charset.has(c)) {
            return Err(lacks(c, self.charset));
        }
        let unit = self.out.text.len();
        self.out.text.push_str("<!--");
        let inner = self.out.text.len();
        self.out.text.push_str(text);
        let end = self.out.text.len();
        self.out.text.push_str("-->");
        Ok(Markup::Comment {
            inner: inner..end,
            unit: unit..self.out.text.len(),
        })
    }

    /// Write the text node `node` as `content` says.
    fn text(&mut self, node: &Text, content: Content) -> Result<()> {
        let Content::Escaped {
            class,
            unread,
            leading_lf,
        } = content
        else {
            if ends_style(&node.text) {
                return Err(Error::malformed(
                    "an HTML style sheet holds `</style`, so a browser would end it early",
                ));
            }
            if let Some(c) = node.text.chars().find(|&c| !self.charset.has(c)) {
                return Err(lacks(c, self.charset));
            }
            self.out.text.push_str(&node.text);
            return Ok(());
        };
        if leading_lf && node.text.starts_with('\n') {
            self.out.text.push('\n');
        }
        let start = self.out.text.len();
        // Each run of pieces read one after another is mapped back whole.
        for (stretch, read) in groups(&node.pieces) {
            let value = &node.text[stretch];
            let at = self.out.text.len();
            self.escaped(value, SpanKind::Text);
            if !self.map(value, at, Read::Start(read.clone())) {
                self.map(value, at, Read::End(read));
            }
        }
        if !unread {
            self.out.mark(Markup::Text {
                range: start..self.out.text.len(),
                class,
            });
        }
        Ok(())
    }

    /// Write the element `id`, kept as `kept`: its start tag, and the frame its
    /// content is written in, if it holds any.
    fn element(&mut self, id: NodeId, mut kept: Kept<'a>) -> Result<Option<Frame>> {
        let attributes = self.kept_attributes(&mut kept);
        let Kept {
            tag,
            inside,
            recorded,
            ..
        } = kept;
        let element = tag.element;
        let local = &element.name.local;
        if element.repeats {
            self.out.record(ContentClass::Undisplayed);
        }
        let html = tag.space == Space::Html;
        let omitted = html
            && attributes.is_empty()
            && Structure::from_local(local)
                .is_some_and(|structure| self.omits(id, structure, inside));
        let children = self.children_of(id);
        let void = html && is_void(local);
        let self_closing = !html && self.first_written(children, inside).is_none();
        let start = self.out.text.len();
        let open = self.out.markup.len();
        if recorded {
            self.out.mark_with(|| Markup::Open {
                name: local.to_string(),
                tag: start..start,
                void: void || self_closing,
            });
        }
        if !omitted {
            let written = self.write_start_tag(element, attributes, self_closing);
            if recorded && let Some(Markup::Open { tag, .. }) = self.out.markup.get_mut(open) {
                *tag = written;
            }
        }
        if void || self_closing {
            // What an element written empty holds is all left out.
            for child in self.dom.siblings(children) {
                if let Decision::Skip(Some(class)) = self.decide(child, inside) {
                    self.out.record(class);
                }
            }
            return Ok(None);
        }
        let content = if html && *local == local_name!("style") {
            Content::Raw
        } else {
            let form_field =
                html && matches!(*local, local_name!("option") | local_name!("textarea"));
            Content::Escaped {
                class: if inside.hidden {
                    Some(ContentClass::Undisplayed)
                } else {
                    form_field.then_some(ContentClass::FormField)
                },
                unread: inside.unread,
                leading_lf: html
                    && matches!(
                        *local,
                        local_name!("pre") | local_name!("textarea") | local_name!("listing")
                    ),
            }
        };
        Ok(Some(Frame {
            next: children,
            inherited: inside,
            content,
            end_tag: (!omitted).then(|| local.clone()),
            recorded,
        }))
    }

    /// The attributes of `kept` written, each with how; the rest are left out,
    /// recorded as what they are.
    fn kept_attributes(&mut self, kept: &mut Kept<'a>) -> Vec<(&'a Attr, Value)> {
        let tag = &kept.tag;
        let element = tag.element;
        let html = tag.space == Space::Html;
        let button = html
            && element.name.local == local_name!("input")
            && tag.attribute("type").is_some_and(|kind| {
                BUTTON_TYPES
                    .iter()
                    .any(|button| kind.eq_ignore_ascii_case(button))
            });
        // The `value` of an `<input>` that is a button is the label it shows,
        // the body.
        let form_value = html
            && !button
            && matches!(
                element.name.local,
                local_name!("input") | local_name!("option") | local_name!("textarea")
            );
        let mut written = Vec::with_capacity(element.attributes.len());
        for attr in &element.attributes {
            let value = match allow::attribute(tag, attr) {
                Attribute::Drop(class) => {
                    self.out.record(class);
                    continue;
                }
                Attribute::Bare => Value::Bare,
                Attribute::Keep { item: false } => Value::Plain,
                Attribute::Keep { item: true } if attr.key == "content" && kept.field.is_some() => {
                    Value::Field(kept.field.take().expect("a field"))
                }
                Attribute::Keep { item: true } if !kept.recorded => Value::Plain,
                Attribute::Keep { item: true } if kept.inside.hidden => {
                    Value::Item(Some(ContentClass::Undisplayed))
                }
                Attribute::Keep { item: true } => {
                    Value::Item(attribute_class(&attr.key, form_value))
                }
            };
            written.push((attr, value));
        }
        written
    }

    /// Write the start tag of `element` with `attributes`, self-closing when
    /// `self_closing`, recording each value written: where it was written.
    fn write_start_tag(
        &mut self,
        element: &Element,
        attributes: Vec<(&Attr, Value)>,
        self_closing: bool,
    ) -> Range<usize> {
        let start = self.out.text.len();
        self.out.text.push('<');
        let at = self.out.text.len();
        self.out.text.push_str(&element.name.local);
        if let Some(source) = &element.source {
            self.map_name(at, source.clone());
        }
        let mut property = None;
        for (attr, value) in attributes {
            self.out.text.push(' ');
            let name_at = self.out.text.len();
            if let Some(prefix) = &attr.name.prefix {
                self.out.text.push_str(prefix);
                self.out.text.push(':');
            }
            self.out.text.push_str(&attr.name.local);
            let name = name_at..self.out.text.len();
            if let Some((source, _)) = &attr.source {
                self.map_name(name_at, source.clone());
            }
            if matches!(value, Value::Bare) {
                continue;
            }
            self.out.text.push_str("=\"");
            let value_at = self.out.text.len();
            self.escaped(&attr.value, SpanKind::Attribute);
            let written = value_at..self.out.text.len();
            self.out.text.push('"');
            if let Some((_, source)) = &attr.source {
                self.map(&attr.value, value_at, Read::Whole(source.clone()));
            }
            match value {
                Value::Item(class) => self.out.mark(Markup::Attribute {
                    name,
                    value: written,
                    class,
                }),
                Value::Field(field) => property = Some((field, written)),
                Value::Bare | Value::Plain => {}
            }
        }
        self.out
            .text
            .push_str(if self_closing { "/>" } else { ">" });
        let tag = start..self.out.text.len();
        if let Some((field, value)) = property {
            self.out.mark(Markup::Property {
                name: field.name,
                label: field.label,
                value,
                unit: tag.clone(),
            });
        }
        tag
    }

    /// Write `text` escaped as HTML writes it as `kind`.
    fn escaped(&mut self, text: &str, kind: SpanKind) {
        let escaped = kind.escaped(text, CharacterReferences::Html, self.charset);
        self.out.text.push_str(&escaped);
    }

    /// Map the name written at `at` back onto `source`, where it was read the
    /// same in some case.
    fn map_name(&mut self, at: usize, source: Range<usize>) {
        if !self.out.is_full() {
            return;
        }
        let written = &self.out.text[at..];
        let read = &self.source[source.clone()];
        if written.len() >= read.len() && written[..read.len()].eq_ignore_ascii_case(read) {
            self.out.map_copied(at..at + read.len(), source);
        }
    }

    /// Map `value`, written escaped at `at`, back onto the source where `read`
    /// places it, if the source there decodes to it. Returns whether it was
    /// mapped; it is left unmapped otherwise.
    fn map(&mut self, value: &str, at: usize, read: Read) -> bool {
        if !self.out.is_full() {
            return true;
        }
        // A value's spelling is at most this many times as long as it.
        let reach = 4 * value.len() + 64;
        let (start, end) = match &read {
            Read::Whole(range) => (range.start, range.end),
            Read::Start(range) => (range.start, range.end.min(range.start + reach)),
            Read::End(range) => (range.start.max(range.end.saturating_sub(reach)), range.end),
        };
        let start = self.source.ceil_char_boundary(start);
        let end = self.source.floor_char_boundary(end);
        let Some(window) = self.source.get(start..end) else {
            return false;
        };
        // Each character read, with the bytes it was read from; a carriage
        // return, alone or before a line feed, reads as a line feed.
        let mut chars_read = Vec::with_capacity(window.len());
        let mut decoded = decoded_chars(window, start, CharacterReferences::Html).peekable();
        while let Some((c, mut from)) = decoded.next() {
            if c == '\r' {
                if let Some((_, lf)) = decoded.next_if(|(next, _)| *next == '\n') {
                    from.end = lf.end;
                }
                chars_read.push(('\n', from));
            } else {
                chars_read.push((c, from));
            }
        }
        let count = value.chars().count();
        let whole = matches!(read, Read::Whole(_));
        if chars_read.len() < count || (whole && chars_read.len() != count) {
            return false;
        }
        let chars_read = match read {
            Read::Start(_) => &chars_read[..count],
            Read::Whole(_) | Read::End(_) => &chars_read[chars_read.len() - count..],
        };
        if !chars_read.iter().map(|(c, _)| *c).eq(value.chars()) {
            return false;
        }
        // Each character is written as itself or as a reference, the only `&`
        // written.
        let mut out = at;
        for (c, (_, from)) in value.chars().zip(chars_read) {
            let len = match self.out.text.as_bytes()[out] {
                b'&' => self.out.text[out..]
                    .find(';')
                    .map_or(1, |semicolon| semicolon + 1),
                _ => c.len_utf8(),
            };
            let written = out..out + len;
            out = written.end;
            if self.out.text[written.clone()] == self.source[from.clone()] {
                self.out.map_copied(written, from.clone());
            } else {
                self.out.map_entity(written, from.clone());
            }
        }
        true
    }
}

/// The stretches of a text read one after another, each with the source it
/// was read from: `pieces`, each its end in the text and its source, joined
/// while each source starts within the one before.
fn groups(
    pieces: &[(usize, Range<usize>)],
) -> impl Iterator<Item = (Range<usize>, Range<usize>)> + '_ {
    let mut pieces = pieces.iter().peekable();
    let mut from = 0;
    std::iter::from_fn(move || {
        let (end, source) = pieces.next()?;
        let (mut text, mut read) = (from..*end, source.clone());
        while let Some((end, source)) = pieces.next_if(|(_, source)| source.start <= read.end) {
            text.end = *end;
            read.end = read.end.max(source.end);
        }
        from = text.end;
        Some((text, read))
    })
}

/// Write the document type identifier `id` into `out`, quoted.
fn quoted(out: &mut String, id: &str) -> Result<()> {
    let quote = match (id.contains('"'), id.contains('\'')) {
        (false, _) => '"',
        (true, false) => '\'',
        (true, true) => {
            return Err(Error::malformed(
                "an HTML document type identifier holds both quotes, which no tag can write",
            ));
        }
    };
    out.push(quote);
    out.push_str(id);
    out.push(quote);
    Ok(())
}

/// Whether the HTML element `local` is void: it holds nothing and has no end
/// tag.
fn is_void(local: &LocalName) -> bool {
    matches!(
        *local,
        local_name!("area")
            | local_name!("base")
            | local_name!("basefont")
            | local_name!("bgsound")
            | local_name!("br")
            | local_name!("col")
            | local_name!("embed")
            | local_name!("frame")
            | local_name!("hr")
            | local_name!("img")
            | local_name!("input")
            | local_name!("keygen")
            | local_name!("link")
            | local_name!("meta")
            | local_name!("param")
            | local_name!("source")
            | local_name!("track")
            | local_name!("wbr")
    )
}

/// Whether a browser moves the HTML element `local` into the document's `head`
/// when met right after it, so a `body` holding one first writes its start
/// tag.
fn moves_into_head(local: &LocalName) -> bool {
    matches!(
        *local,
        local_name!("base")
            | local_name!("basefont")
            | local_name!("bgsound")
            | local_name!("link")
            | local_name!("meta")
            | local_name!("noframes")
            | local_name!("noscript")
            | local_name!("script")
            | local_name!("style")
            | local_name!("template")
            | local_name!("title")
    )
}

/// What the value of the attribute `key` (lowercased) is when it is not the
/// body: alternative text, or a form field's value when `form_value` says the
/// element's `value` is one.
fn attribute_class(key: &str, form_value: bool) -> Option<ContentClass> {
    if matches!(key, "alt" | "aria-description" | "aria-label") {
        return Some(ContentClass::AltText);
    }
    (key == "value" && form_value).then_some(ContentClass::FormField)
}

/// Whether a comment's `text` is a conditional comment (`[if IE]>…`), markup an
/// old browser parses and runs.
fn is_conditional(text: &str) -> bool {
    text.trim_start().starts_with("[if")
}

/// Whether the text of a style sheet holds an end tag a browser ends it at:
/// `</style` in any case, then whitespace, a `/`, a `>`, or its end.
fn ends_style(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.windows(7).enumerate().any(|(at, window)| {
        window.eq_ignore_ascii_case(b"</style")
            && bytes
                .get(at + 7)
                .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
    })
}

/// The refusal of a character `charset` lacks where no reference can stand for
/// it.
fn lacks(c: char, charset: &Charset) -> Error {
    Error::malformed(format!(
        "HTML holds `{c}`, which its charset {} lacks, where no reference can stand for it",
        charset.name()
    ))
}
