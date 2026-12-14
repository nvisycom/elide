//! [`MarkupSanitizer`]: rebuild a markup document from what it renders.
//!
//! The rebuild runs before the document's text is extracted. It reads the
//! source once and writes a new document from an allowlist, so the extraction
//! that follows (and its byte-faithful splice) runs over exactly what will
//! ship. Text, attribute values, and kept comments are copied as written, so
//! their character references read as they did; everything the allowlist does
//! not name is left out and recorded by what it is.
//!
//! - **HTML**: each element is copied only if it renders in the vocabulary it
//!   is read in (HTML, or the SVG and MathML a page embeds, entered and left as
//!   a browser does), keeping only the attributes that element renders with,
//!   each written once (see [`html`]). An element the allowlist does not name
//!   goes with everything inside it, as do:
//!   - **active content**: `<script>`, plugin objects, frames, SVG animation;
//!   - **content never displayed**: a `<template>`, a closed `<dialog>`, a
//!     hidden `<input>`, an element marked `hidden` (one only hidden until
//!     found stays), MathML phantoms and annotations, and what a browser reads
//!     as a comment ending at its first `>`: a CDATA section (outside SVG and
//!     MathML) or processing instruction, which goes whatever the policy
//!     (one holding a `>`, which a browser ends earlier than this reader, is
//!     refused);
//!   - **external references**: a `<base>`, a remote `<link>` or style sheet.
//!
//!   A `<textarea>` or `<title>` whose body holds markup, which a browser reads
//!   as text, is refused. An element left out ends where a browser ends it: at
//!   its end tag, at a start tag that closes it when HTML lets its end tag be
//!   left out, at an end tag closing an element open around it, or where HTML
//!   breaks out of SVG and MathML.
//!
//!   Of a kept element's attributes, `on*` event handlers and URLs that run
//!   script (`javascript:`, `vbscript:`, `data:text/html`, read the way a
//!   browser reads them), what the page loads from a server when opened, a
//!   hyperlink's `ping`, and inline style that loads from a server go even when
//!   the allowlist names them. A `<meta>` that acts when the page opens (a
//!   redirect, a cookie) goes always, and one that describes the page unless
//!   the policy keeps the document's [`Properties`].
//!
//!   Content never displayed is kept when the policy keeps [`Undisplayed`]
//!   content, but for a MathML `annotation-xml` and what a browser reads as a
//!   comment: the element is then rebuilt as what it otherwise is, and where
//!   it reaches in the rebuilt text is recorded ([`Rebuilt::undisplayed`]), as
//!   is each repeated attribute a browser ignores, so what is read there is
//!   surfaced as such.
//! - **XML**: the document as parsed, without processing instructions, its
//!   document type, or XInclude (whose namespace is compared with its
//!   references decoded); a document whose root is an XInclude is refused.
//! - **Comments** go unless the policy keeps [`Comment`]s; a conditional
//!   comment, markup an old browser runs, always.
//!
//! A document type that declares entities, or in XML names an external one, is
//! refused outright: the text its references stand for is never extracted, so
//! it would ship past detection.
//!
//! The rebuild is a fixed point: rebuilding what it wrote writes the same
//! bytes, which is how an encoded document is [`check`]ed.
//!
//! [`Properties`]: ContentClass::Properties
//! [`Undisplayed`]: ContentClass::Undisplayed
//! [`Comment`]: ContentClass::Comment
//! [`check`]: MarkupSanitizer::check

mod html;
mod open;
mod url;

use std::collections::HashMap;
use std::iter;
use std::ops::Range;

use elide_codec::StrippedContent;
use elide_codec::extract::{OffsetMap, OffsetRun, RunKind};
use elide_core::content::{ContentClass, EffectiveContentPolicy};
use elide_core::{Error, Result};
use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};

use self::html::{Element, Space};
use self::open::OpenElements;
use self::url::css_loads_remote;
use crate::engine::config::Dialect;
use crate::engine::reader::{EventSpans, configure, malformed_markup};
use crate::engine::tag::{HtmlAttribute, HtmlTag, HtmlTagExt, tag_name};
use crate::engine::vocabulary::Visibility;
use crate::references::{CharacterReferences, decoded};

/// The XInclude namespace, whose `include` element pulls in another document.
const XINCLUDE: &str = "http://www.w3.org/2001/XInclude";

/// Rebuilds a markup document under a [`EffectiveContentPolicy`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct MarkupSanitizer {
    dialect: Dialect,
    policy: EffectiveContentPolicy,
}

impl MarkupSanitizer {
    /// A sanitizer for `dialect` documents under `policy`.
    pub(crate) fn new(dialect: Dialect, policy: EffectiveContentPolicy) -> Self {
        Self { dialect, policy }
    }

    /// `raw` rebuilt from its allowlist, the record of what was left out,
    /// where each stretch of the rebuilt text was in `raw`, and what of it is
    /// never displayed.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the markup cannot be read, a browser
    /// would read it differently from this reader, or its document type
    /// declares entities or (in XML) names an external one.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn sanitize(&self, raw: String) -> Result<Rebuilt> {
        let mut rebuild = Rebuild::new(self, &raw);
        rebuild.run()?;
        Ok(Rebuilt {
            text: rebuild.out,
            stripped: rebuild.stripped,
            offsets: OffsetMap::new(rebuild.copied),
            undisplayed: rebuild.undisplayed,
        })
    }

    /// Check that `raw` is what a rebuild writes: rebuilding it changes
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Sanitization`] if a rebuild would change `raw`, or the
    /// errors of [`sanitize`].
    ///
    /// [`ErrorKind::Sanitization`]: elide_core::ErrorKind::Sanitization
    /// [`sanitize`]: Self::sanitize
    pub(crate) fn check(&self, raw: &str) -> Result<()> {
        let mut rebuild = Rebuild::new(self, raw);
        rebuild.run()?;
        if rebuild.out == raw {
            return Ok(());
        }
        let at = raw
            .bytes()
            .zip(rebuild.out.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| raw.len().min(rebuild.out.len()));
        let what = rebuild
            .stripped
            .iter()
            .next()
            .map_or_else(String::new, |entry| format!(" ({})", entry.class));
        Err(Error::sanitization(format!(
            "encoded markup is not what a rebuild writes: it differs at byte {at}{what}"
        )))
    }

    /// Refuse a document type whose text detection would not see: one that
    /// declares entities, or (in XML, where a consumer fetches it) names an
    /// external one. HTML's document type is never fetched.
    fn check_doctype(&self, doctype: &str) -> Result<()> {
        if doctype.contains("<!ENTITY") {
            return Err(Error::malformed(
                "markup document type declares entities, whose text would bypass detection",
            ));
        }
        let external = doctype.contains("SYSTEM") || doctype.contains("PUBLIC");
        if self.dialect == Dialect::Xml && external {
            return Err(Error::malformed(
                "XML document type names an external one, whose text would bypass detection",
            ));
        }
        Ok(())
    }
}

/// A document rebuilt from its allowlist.
#[derive(Debug)]
pub(crate) struct Rebuilt {
    /// The rebuilt text.
    pub(crate) text: String,
    /// What was left out.
    pub(crate) stripped: StrippedContent,
    /// The map from the rebuilt text onto the text it was rebuilt from: each
    /// stretch copied from it one-for-one onto where it was, and what the
    /// rebuild wrote of its own (a closing `<span></span>`, an escape) onto
    /// nothing.
    pub(crate) offsets: OffsetMap,
    /// The stretches of the rebuilt text a browser never displays, in order,
    /// when the policy keeps such content: an element and everything in it, or
    /// an attribute a browser ignores.
    pub(crate) undisplayed: Vec<Range<usize>>,
}

/// One rebuild of a document: the source, what has been written, and where the
/// reader is.
struct Rebuild<'a> {
    sanitizer: &'a MarkupSanitizer,
    raw: &'a str,
    out: String,
    /// Where each stretch of `out` copied from `raw` was in it.
    copied: Vec<OffsetRun>,
    stripped: StrippedContent,
    /// The element being left out with its subtree.
    dropping: Option<Region>,
    /// The element never displayed being kept, and where it starts in `out`.
    hidden: Option<Hidden>,
    /// The stretches of `out` never displayed, closed so far, in order and
    /// disjoint (see [`hide`]).
    ///
    /// [`hide`]: Self::hide
    undisplayed: Vec<Range<usize>>,
    /// The `<style>` element being read.
    style: Option<StyleSheet>,
    /// The SVG and MathML a page has entered, and the HTML read inside them,
    /// innermost last.
    spaces: Vec<Foreign>,
    /// The HTML elements kept and open outside SVG and MathML and an element
    /// kept hidden, but for the document's `html`, `head` and `body`.
    open: OpenElements,
    /// Whether `open` is what a browser has open, which it is not once a tag
    /// may have closed otherwise.
    exact: bool,
    /// Where the output ends in a `&` and the letters, digits, or `#` after it,
    /// copied from text: the `&`'s offset and the output's length then.
    dangling: Option<(usize, usize)>,
    /// The HTML `<textarea>` or `<title>` whose body is being read.
    rcdata: Option<&'static str>,
    /// Whether a kept HTML `<noscript>` is open.
    noscript: bool,
    /// How many XML elements are open.
    depth: usize,
}

/// What an HTML start tag opens, as the rebuild reads it.
struct Opening {
    /// The element's name, lowercased.
    name: String,
    /// The vocabulary the element is read in.
    space: Space,
    /// The vocabulary its content and attributes are read in: the root of SVG
    /// or MathML enters its own.
    own: Space,
    /// Whether it opens an element, rather than being void or self-closed.
    opens: bool,
    /// Whether its start tag left SVG or MathML.
    left: bool,
}

/// Where an event falls against the element being left out.
enum Skip {
    /// Inside it, left out with it.
    Inside,
    /// Its end: the event ends it and is left out with it.
    Last,
    /// After it: the event ends it and is read on its own.
    Outside,
    /// The document ended inside it.
    End,
}

/// What the rebuild does with an event once a text body has read it.
enum Flow {
    /// Rebuild it.
    Rebuild,
    /// It is done with: read the next one.
    Next,
    /// The document ended.
    Stop,
}

impl<'a> Rebuild<'a> {
    fn new(sanitizer: &'a MarkupSanitizer, raw: &'a str) -> Self {
        Self {
            sanitizer,
            raw,
            out: String::with_capacity(raw.len()),
            copied: Vec::new(),
            stripped: StrippedContent::new(),
            dropping: None,
            hidden: None,
            undisplayed: Vec::new(),
            style: None,
            spaces: Vec::new(),
            open: OpenElements::new(),
            exact: true,
            dangling: None,
            rcdata: None,
            noscript: false,
            depth: 0,
        }
    }

    fn html(&self) -> bool {
        self.sanitizer.dialect == Dialect::Html
    }

    /// The vocabulary the reader is in.
    fn space(&self) -> Space {
        self.spaces
            .last()
            .map_or(Space::Html, |foreign| foreign.space)
    }

    /// Whether the element open is surely SVG or MathML, though it read its
    /// content as HTML: an `mtext` with nothing open in it. A browser reads a
    /// CDATA section there as one, elsewhere in HTML as a comment.
    fn in_foreign_element(&self) -> bool {
        self.spaces.last().is_some_and(|foreign| {
            foreign.space != Space::Html || (foreign.open.is_empty() && foreign.exact)
        })
    }

    /// Whether an HTML `<style>`, whose body a browser reads as text, is open.
    fn in_raw_style(&self) -> bool {
        self.style.as_ref().is_some_and(|sheet| sheet.as_text)
    }

    fn record(&mut self, class: ContentClass) {
        self.stripped.record(class, None, 1);
    }

    /// Whether the policy keeps content of `class`.
    fn keeps(&self, class: ContentClass) -> bool {
        self.sanitizer.policy.keeps(class)
    }

    /// Whether content `visibility` says is never displayed goes.
    fn hidden_goes(&self, visibility: Visibility) -> bool {
        !visibility.kept(self.sanitizer.policy)
    }

    /// Record that `range` of the output is never displayed. Each range is
    /// recorded once the output reaches its end, so none ends before the last
    /// recorded: one starting no later than it takes it in.
    fn hide(&mut self, range: Range<usize>) {
        while self
            .undisplayed
            .last()
            .is_some_and(|last| range.start <= last.start)
        {
            self.undisplayed.pop();
        }
        match self.undisplayed.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => self.undisplayed.push(range),
        }
    }

    fn copy(&mut self, span: Range<usize>) {
        let raw = self.raw;
        self.copy_str(&raw[span]);
    }

    /// Write `text`, the rebuild's own, mapped onto nothing.
    fn emit(&mut self, text: &str) {
        self.out.push_str(text);
    }

    /// Write `text`, a stretch of the source, mapped onto where it is in it.
    fn copy_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let at = self.out.len();
        self.out.push_str(text);
        let from = self.raw.substr_range(text).map(Range::from);
        debug_assert!(from.is_some(), "text copied is a stretch of the source");
        let Some(from) = from else {
            return;
        };
        match self.copied.last_mut() {
            Some(last)
                if last.kind == RunKind::Identity
                    && last.decoded.end == at
                    && last.raw.end == from.start =>
            {
                last.decoded.end = self.out.len();
                last.raw.end = from.end;
            }
            _ => self
                .copied
                .push(OffsetRun::identity(at..self.out.len(), from)),
        }
    }

    /// Write `text`, which the rebuild writes in place of the source bytes
    /// `from` (an escape for a `>` they held), mapped onto all of them.
    fn write_over(&mut self, text: &str, from: Range<usize>) {
        let at = self.out.len();
        self.out.push_str(text);
        self.copied
            .push(OffsetRun::entity(at..self.out.len(), from));
    }

    /// The source bytes the output from `at` to its end was copied from, if
    /// any. Only the runs ending past `at` are read, from the last back.
    fn source_of(&self, at: usize) -> Option<Range<usize>> {
        self.copied
            .iter()
            .rev()
            .take_while(|run| run.decoded.end > at)
            .map(|run| match run.kind {
                RunKind::Identity if run.decoded.start < at => {
                    run.raw.start + (at - run.decoded.start)..run.raw.end
                }
                _ => run.raw.clone(),
            })
            .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
    }

    /// Cut the output back to its first `len` bytes. A stretch copied whole is
    /// cut with it; one written in place of source bytes goes whole. Only the
    /// runs and the stretches never displayed ending past `len` are touched,
    /// from the last back.
    fn cut(&mut self, len: usize) {
        self.out.truncate(len);
        while self
            .undisplayed
            .last()
            .is_some_and(|range| range.start >= len)
        {
            self.undisplayed.pop();
        }
        if let Some(range) = self.undisplayed.last_mut() {
            range.end = range.end.min(len);
        }
        if let Some(hidden) = self.hidden.as_mut() {
            hidden.start = hidden.start.min(len);
        }
        while let Some(last) = self.copied.last_mut()
            && last.decoded.end > len
        {
            if last.kind == RunKind::Identity && last.decoded.start < len {
                last.raw.end -= last.decoded.end - len;
                last.decoded.end = len;
                break;
            }
            self.copied.pop();
        }
    }

    fn run(&mut self) -> Result<()> {
        let raw = self.raw;
        let dialect = self.sanitizer.dialect;
        let mut reader = NsReader::from_str(raw);
        configure(reader.config_mut(), dialect);
        // quick-xml reports positions past a leading BOM, which is copied
        // ahead of the document.
        let mut spans = EventSpans::new(raw);
        self.copy_str(&raw[..spans.bom()]);

        loop {
            let (namespace, event) = reader.read_resolved_event().map_err(malformed_markup)?;
            let in_xinclude = match namespace {
                ResolveResult::Bound(Namespace(uri)) => is_xinclude(uri)?,
                _ => false,
            };
            let span = spans.next(reader.buffer_position());
            // An end tag's name, lowercased, read once for every check of it.
            let end = match &event {
                Event::End(e) => Some(tag_name(e, raw, dialect)?),
                _ => None,
            };
            let end = end.as_deref();
            let ends_hidden = self.follow_hidden(&event, end)?;
            let stop = self.event(&event, end, span, in_xinclude)?;
            if ends_hidden {
                self.end_hidden();
            }
            if stop {
                break;
            }
        }
        // A style sheet left open by lenient HTML runs to the end.
        self.close_style();
        self.end_hidden();
        Ok(())
    }

    /// Rebuild `event`, read at `span`, ending the element `end` if an end tag
    /// and in the XInclude namespace if `in_xinclude`. Returns whether the
    /// document ended.
    fn event(
        &mut self,
        event: &Event<'_>,
        end: Option<&str>,
        span: Range<usize>,
        in_xinclude: bool,
    ) -> Result<bool> {
        let raw = self.raw;
        let html = self.html();
        if let Some(region) = self.dropping.as_mut() {
            let around = self.spaces.is_empty().then_some((&self.open, self.exact));
            match region.skip(event, end, raw, around)? {
                Skip::Inside => return Ok(false),
                Skip::Last => {
                    self.dropping = None;
                    return Ok(false);
                }
                Skip::Outside => self.dropping = None,
                Skip::End => return Ok(true),
            }
        }
        match self.text_body(event, end, span.clone())? {
            Flow::Rebuild => {}
            Flow::Next => return Ok(false),
            Flow::Stop => return Ok(true),
        }
        match event {
            Event::Eof => return Ok(true),
            Event::Text(text) => {
                if let Some(sheet) = self.style.as_mut() {
                    sheet.css.push_str(text.as_ref());
                }
                if html {
                    self.copy_html_text(span);
                } else {
                    self.copy_xml_text(span);
                }
            }
            Event::GeneralRef(_) => {
                // A style sheet in SVG or MathML is markup, whose
                // references a browser decodes before reading the CSS.
                if let Some(sheet) = self.style.as_mut() {
                    sheet
                        .css
                        .push_str(&decoded(&raw[span.clone()], CharacterReferences::Html));
                }
                self.copy(span);
            }
            // A browser reads a CDATA section as one only in an SVG or MathML
            // element, and a processing instruction never: in HTML each is a
            // comment, never kept. One ending elsewhere than where this
            // reader ends it is refused (see `ends_early`).
            Event::CData(_)
                if html
                    && !self.in_foreign_element()
                    && self.hidden_goes(Visibility::HiddenNeverKept) =>
            {
                self.record(ContentClass::Undisplayed);
            }
            Event::Decl(_) | Event::PI(_)
                if html && self.hidden_goes(Visibility::HiddenNeverKept) =>
            {
                self.record(ContentClass::Undisplayed);
            }
            Event::CData(text) => {
                if let Some(sheet) = self.style.as_mut() {
                    sheet.css.push_str(text.as_ref());
                }
                self.copy(span);
            }
            Event::Decl(_) => self.copy(span),
            Event::PI(instruction) => {
                let content = if instruction.as_ref().starts_with("xml-stylesheet") {
                    ContentClass::Link
                } else {
                    ContentClass::ApplicationData
                };
                self.record(content);
            }
            Event::DocType(doctype) => {
                self.sanitizer.check_doctype(doctype.as_ref())?;
                if html {
                    self.copy(span);
                } else {
                    self.record(ContentClass::ApplicationData);
                }
            }
            // A conditional comment is markup an old browser runs, whatever
            // the policy does with comments.
            Event::Comment(text) if html && is_conditional(text.as_ref()) => {
                self.record(ContentClass::Script);
            }
            Event::Comment(_) => {
                if self.keeps(ContentClass::Comment) {
                    self.copy(span);
                } else {
                    self.record(ContentClass::Comment);
                }
            }
            Event::Start(e) | Event::Empty(e) if html => self.html_start(e)?,
            Event::Start(e) if in_xinclude => self.xinclude(e, true)?,
            Event::Empty(e) if in_xinclude => self.xinclude(e, false)?,
            Event::Start(_) => {
                self.depth += 1;
                self.copy(span);
            }
            Event::Empty(_) => self.copy(span),
            // `end` names every end tag.
            Event::End(e) if html => {
                self.html_end(e.html5_tag(raw)?.name, end.unwrap_or_default())?;
            }
            Event::End(_) => {
                self.depth = self.depth.saturating_sub(1);
                self.copy(span);
            }
        }
        Ok(false)
    }

    /// Follow `event`, ending the element `end` if an end tag, against the
    /// element never displayed being kept. Returns whether the event is its
    /// end tag, part of it, so it ends once that is rebuilt; an event past its
    /// end ends it here.
    fn follow_hidden(&mut self, event: &Event<'_>, end: Option<&str>) -> Result<bool> {
        let Some(hidden) = self.hidden.as_mut() else {
            return Ok(false);
        };
        let around = self.spaces.is_empty().then_some((&self.open, self.exact));
        match hidden.region.skip(event, end, self.raw, around)? {
            Skip::Inside => Ok(false),
            Skip::Last => Ok(true),
            Skip::Outside | Skip::End => {
                self.end_hidden();
                Ok(false)
            }
        }
    }

    /// Record what the element never displayed being kept reached in the
    /// output, if one is.
    fn end_hidden(&mut self) {
        if let Some(hidden) = self.hidden.take() {
            self.hide(hidden.start..self.out.len());
        }
    }

    /// Read `event`, read at `span` and ending the element `end` if an end tag,
    /// against the HTML text body open, whose text a browser reads up to its
    /// own end tag, so markup this reader sees in it would be rebuilt as what
    /// it is not:
    ///
    /// - with script on, a `<noscript>` body runs to its first `</noscript`,
    ///   which markup copied as written must not hold, nor a style sheet read
    ///   as text;
    /// - a `<style>` body is copied as the text it is (see [`style_text`]);
    /// - a construct a browser ends before quick-xml does hides live markup
    ///   inside it from this reader;
    /// - a `<textarea>` or `<title>` body holds no markup.
    ///
    /// [`style_text`]: Self::style_text
    fn text_body(
        &mut self,
        event: &Event<'_>,
        end: Option<&str>,
        span: Range<usize>,
    ) -> Result<Flow> {
        if self.noscript {
            if !self.in_raw_style() && end == Some("noscript") {
                self.noscript = false;
            } else {
                check_text_end(&self.raw[span.clone()], "noscript")?;
            }
        }
        if self.in_raw_style() {
            return self.style_text(event, end, span);
        }
        if self.html()
            && let Some(construct) = ends_early(event, self.in_foreign_element())
        {
            return Err(Error::malformed(format!(
                "a browser ends this HTML {construct} at an earlier `>`, so markup inside it renders"
            )));
        }
        if let Some(element) = self.rcdata {
            match event {
                Event::Text(_) | Event::GeneralRef(_) | Event::Eof => {}
                Event::End(_) if end == Some(element) => self.rcdata = None,
                _ => {
                    return Err(Error::malformed(format!(
                        "a browser reads the markup inside this HTML <{element}> as its text"
                    )));
                }
            }
        }
        Ok(Flow::Rebuild)
    }

    /// Leave out the XInclude start tag `e`, which `is_start` when it is no
    /// empty-element tag, with what it holds.
    fn xinclude(&mut self, e: &BytesStart<'_>, is_start: bool) -> Result<()> {
        if self.depth == 0 {
            return Err(Error::malformed(
                "the XML document element is an XInclude, which leaves no document",
            ));
        }
        self.record(ContentClass::Link);
        if is_start {
            // XML has one vocabulary, which the region never reads.
            let name = tag_name(e, self.raw, Dialect::Xml)?;
            self.dropping = Some(Region::new(name, Space::Html, Dialect::Xml));
        }
        Ok(())
    }

    /// Copy the XML text at `span`. A `]]>` is not allowed in text, so where a
    /// removal joins `]` to `]>` its `>` is written as a reference.
    fn copy_xml_text(&mut self, span: Range<usize>) {
        let text = &self.raw[span.clone()];
        let before = self
            .out
            .bytes()
            .rev()
            .take(2)
            .take_while(|&b| b == b']')
            .count();
        let lead = text.bytes().take_while(|&b| b == b']').count();
        if before > 0 && before + lead >= 2 && text.as_bytes().get(lead) == Some(&b'>') {
            self.copy_str(&text[..lead]);
            let gt = span.start + lead;
            self.write_over("&gt;", gt..gt + 1);
            self.copy_str(&text[lead + 1..]);
        } else {
            self.copy_str(text);
        }
    }

    /// Copy the HTML text at `span`. Where a removal leaves a `&` with the
    /// letters, digits, or `#` after it, which the text would continue into a
    /// reference, those are written as the text a browser reads them as,
    /// escaped, so no reference spans the removal.
    fn copy_html_text(&mut self, span: Range<usize>) {
        let text = &self.raw[span];
        if let Some((amp, len)) = self.dangling
            && len == self.out.len()
            && self.out.as_bytes().get(amp) == Some(&b'&')
            && text.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '#' | ';'))
        {
            let reads = html::text_reference(&self.out[amp..]);
            let escaped = reads.replace('&', "&amp;").replace('<', "&lt;");
            let from = self.source_of(amp);
            self.cut(amp);
            match from {
                Some(from) => self.write_over(&escaped, from),
                None => self.emit(&escaped),
            }
        }
        let start = self.out.len();
        self.copy_str(text);
        let run = text
            .bytes()
            .rev()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'#')
            .count();
        self.dangling = text[..text.len() - run]
            .ends_with('&')
            .then(|| (start + text.len() - run - 1, self.out.len()));
    }

    /// Leave the SVG and MathML the reader is in, back to the HTML around them,
    /// closing a style sheet read inside them. Returns whether there was any to
    /// leave.
    fn leave_foreign(&mut self) -> bool {
        let mut left = false;
        while self
            .spaces
            .last()
            .is_some_and(|foreign| foreign.space != Space::Html)
        {
            self.spaces.pop();
            left = true;
        }
        if left {
            self.close_style();
        }
        left
    }

    /// Copy `event`, read at `span` and ending the element `end` if an end tag,
    /// inside an HTML `<style>`, whose body a browser reads as text, up to its
    /// end tag.
    fn style_text(
        &mut self,
        event: &Event<'_>,
        end: Option<&str>,
        span: Range<usize>,
    ) -> Result<Flow> {
        match event {
            Event::Eof => return Ok(Flow::Stop),
            Event::End(_) if end == Some("style") => {
                self.copy(span);
                self.close_style();
                return Ok(Flow::Next);
            }
            // The body is raw text, read as written: a comment, a tag or a
            // reference in it is text too, but for a `</style` in it, which a
            // browser ends the body at.
            _ => {
                check_text_end(&self.raw[span.clone()], "style")?;
                if let Some(sheet) = self.style.as_mut() {
                    sheet.css.push_str(&self.raw[span.clone()]);
                }
            }
        }
        self.copy(span);
        Ok(Flow::Next)
    }

    /// Close the `<style>` being read: one that loads from a server goes whole.
    fn close_style(&mut self) {
        if let Some(sheet) = self.style.take()
            && css_loads_remote(&sheet.css)
        {
            self.cut(sheet.start);
            // A `&` left dangling in the sheet goes with it; one before the
            // sheet still dangles across the removal.
            if self.dangling.is_some_and(|(amp, _)| amp >= sheet.start) {
                self.dangling = None;
            }
            self.record(ContentClass::Link);
        }
    }

    /// Rebuild the HTML start tag `e`.
    fn html_start(&mut self, e: &BytesStart<'_>) -> Result<()> {
        let tag = e.html5_tag(self.raw)?;
        let name = tag.name.to_ascii_lowercase();
        let left = html::breaks_out(self.space(), &name, &tag.attributes) && self.leave_foreign();
        // A MathML token element reads HTML, but for an `mglyph` or
        // `malignmark` started right in it, which stays MathML.
        let space = match self.spaces.last() {
            Some(foreign)
                if foreign.space == Space::Html
                    && foreign.open.is_empty()
                    && html::integration_point(Space::Math, &foreign.root)
                    && html::stays_math(&name) =>
            {
                if !foreign.exact {
                    return Err(unsure_foreign());
                }
                Space::Math
            }
            _ => self.space(),
        };
        // A start tag that implies the end of the HTML element open right in
        // the element read as HTML, or outside SVG and MathML, closes it, kept
        // or not.
        if space == Space::Html {
            match self.spaces.last_mut() {
                Some(foreign) if foreign.space == Space::Html => {
                    start_html(&mut foreign.open, &mut foreign.exact, &name);
                }
                None if self.hidden.is_none() && !html::frames_document(&name) => {
                    start_html(&mut self.open, &mut self.exact, &name);
                }
                _ => {}
            }
        }
        let (element, hidden) = html::element(space, &name, &tag.attributes, self.sanitizer.policy);
        // The vocabulary the element's content is read in, and its
        // attributes: the root of SVG or MathML enters its own, kept or not.
        let own = match space {
            Space::Html => html::enters(&name).unwrap_or(Space::Html),
            _ => space,
        };
        let opening = Opening {
            opens: html::opens(own, &name, tag.self_closing),
            name,
            space,
            own,
            left,
        };
        if let Element::Drop(class) = element {
            self.drop_start(class, opening);
            return Ok(());
        }
        // An element never displayed is kept here only when the policy keeps
        // such content; inside one, everything is.
        let hides = hidden && self.hidden.is_none();
        let start = self.write_start_tag(&tag, &opening.name, opening.own);
        if hides && opening.opens {
            self.hidden = Some(Hidden {
                region: Region::opened(&opening),
                start,
            });
        } else if hides {
            self.hide(start..self.out.len());
        }
        if opening.opens {
            self.open_kept(element, opening, start)?;
        }
        Ok(())
    }

    /// Leave out, as content of `class`, the HTML element `opening` starts,
    /// with what it holds when it opens.
    fn drop_start(&mut self, class: ContentClass, opening: Opening) {
        self.record(class);
        if opening.left {
            // The output leaves SVG or MathML where the source does, so a
            // rebuild of it reads what follows the same way.
            self.emit("<span></span>");
        }
        if opening.opens {
            self.dropping = Some(Region::opened(&opening));
        }
    }

    /// Write the start tag `tag` of the kept element `name`, whose attributes
    /// are read in `own`, with the attributes it keeps. Returns where it starts
    /// in the output.
    fn write_start_tag(&mut self, tag: &HtmlTag<'_>, name: &str, own: Space) -> usize {
        let start = self.out.len();
        self.emit("<");
        self.copy_str(tag.name);
        // Each attribute read, and whether its first copy was kept.
        let mut seen = HashMap::with_capacity(tag.attributes.len());
        let mut last: Option<&HtmlAttribute<'_>> = None;
        for attr in &tag.attributes {
            let key = attr.name.to_ascii_lowercase();
            let removal = html::attribute(own, name, &key, attr.value);
            // A browser reads the first of a repeated attribute and ignores
            // the rest, which still carry their value: content never
            // displayed, kept only behind a first copy kept, which a rebuild
            // then still reads first.
            let repeated = seen.get(&key).copied();
            let visibility = match repeated {
                None => {
                    seen.insert(key, removal.is_none());
                    Visibility::Shown
                }
                Some(true) => Visibility::Hidden,
                Some(false) => Visibility::HiddenNeverKept,
            };
            let removal = if self.hidden_goes(visibility) {
                Some(ContentClass::Undisplayed)
            } else {
                removal
            };
            if let Some(class) = removal {
                self.record(class);
                continue;
            }
            self.emit(" ");
            let at = self.out.len();
            self.copy_str(attr.source);
            if repeated.is_some() {
                self.hide(at..self.out.len());
            }
            last = Some(attr);
        }
        if tag.self_closing {
            // An unquoted value would read a `/` right after it as its own;
            // a quoted one starts right after its quote.
            let unquoted = last.is_some_and(|attr| {
                attr.value.is_some_and(|value| {
                    attr.source
                        .substr_range(value)
                        .and_then(|range| range.start.checked_sub(1))
                        .is_none_or(|quote| !matches!(attr.source.as_bytes()[quote], b'"' | b'\''))
                })
            });
            self.emit(if unquoted { " />" } else { "/>" });
        } else {
            self.emit(">");
        }
        start
    }

    /// Open the kept `element` `opening` starts, whose start tag begins at
    /// `style_start` in the output.
    fn open_kept(&mut self, element: Element, opening: Opening, style_start: usize) -> Result<()> {
        match element {
            Element::Enter(entered) => self
                .spaces
                .push(Foreign::new(entered, opening.name.clone())),
            // Inside an SVG `desc` or a MathML `mi`, a browser reads HTML
            // until the element ends.
            _ if html::integration_point(opening.space, &opening.name) => {
                self.spaces
                    .push(Foreign::new(Space::Html, opening.name.clone()));
            }
            _ => {
                if let Some(foreign) = self.spaces.last_mut() {
                    // An `mglyph` in a token element is MathML, which ends
                    // by other rules than the HTML around it.
                    if foreign.space == Space::Html && opening.space != Space::Html {
                        foreign.exact = false;
                    }
                    foreign.open.push(opening.name.clone(), ());
                } else if self.hidden.is_none() && !html::frames_document(&opening.name) {
                    self.open.push(opening.name.clone(), ());
                }
            }
        }
        if opening.space == Space::Html && opening.name == "noscript" {
            self.noscript = true;
        }
        if opening.space == Space::Html
            && let Some(element) = html::rcdata_element(&opening.name)
        {
            self.rcdata = Some(element);
        }
        if opening.name == "style" {
            // A style sheet in another leaves the outer one's end unchecked.
            if self.style.is_some() {
                return Err(Error::malformed(
                    "a style sheet nested in another is not read as one",
                ));
            }
            self.style = Some(StyleSheet {
                start: style_start,
                css: String::new(),
                as_text: opening.space == Space::Html,
            });
        }
        Ok(())
    }

    /// Rebuild the HTML end tag `written`, named `name` lowercased.
    fn html_end(&mut self, written: &str, name: &str) -> Result<()> {
        let space = self.space();
        // An end tag holds nothing, so one the allowlist does not name is
        // left out unrecorded; a stray HTML one in SVG or MathML still acts.
        let named = html::names(space, name) || html::names(Space::Html, name);
        if self.spaces.is_empty() && self.hidden.is_none() {
            end_html(&mut self.open, &mut self.exact, name);
        }
        let closed = self.end_foreign(name)?;
        // A `style` is always named.
        if named || closed {
            self.emit("</");
            self.copy_str(written);
            self.emit(">");
        }
        // A style sheet in SVG ends with the element it is.
        if self.style.as_ref().is_some_and(|sheet| !sheet.as_text)
            && !self
                .spaces
                .iter()
                .any(|foreign| foreign.space != Space::Html && foreign.open.contains("style"))
        {
            self.close_style();
        }
        Ok(())
    }

    /// Close what the end tag `name` (lowercased) closes of the SVG and MathML
    /// open and the HTML read inside them. Returns whether it closed an SVG or
    /// MathML element.
    ///
    /// Where an HTML element is open, a browser reads it by HTML's rules, which
    /// stop at the element reading HTML. Where an SVG or MathML element is,
    /// even one reading HTML, it closes the innermost of them of its name with
    /// everything inside it, and failing one, falls to HTML's rules from the
    /// first HTML element; those stop at an element reading HTML passed on the
    /// way.
    fn end_foreign(&mut self, name: &str) -> Result<bool> {
        let Some(last) = self.spaces.last_mut() else {
            return Ok(false);
        };
        if last.space == Space::Html && !last.open.is_empty() {
            if !end_html(&mut last.open, &mut last.exact, name)
                && !last.exact
                && self.names_foreign(name)
            {
                return Err(unsure_foreign());
            }
            return Ok(false);
        }
        // `</br>` and `</p>` leave SVG and MathML, as an HTML start tag does,
        // and are read as HTML.
        if last.space != Space::Html && matches!(name, "br" | "p") {
            self.leave_foreign();
            return Ok(true);
        }
        let mut passed_point = false;
        for at in (0..self.spaces.len()).rev() {
            let foreign = &mut self.spaces[at];
            if foreign.space == Space::Html {
                if !foreign.exact {
                    return Err(unsure_foreign());
                }
                if !foreign.open.is_empty() {
                    // An HTML element, past SVG or MathML elements.
                    if !passed_point && foreign.open.contains(name) {
                        return Err(unsure_foreign());
                    }
                    return Ok(false);
                }
                if foreign.root == name {
                    self.spaces.truncate(at);
                    return Ok(true);
                }
                passed_point = true;
            } else if foreign.open.close(name) {
                self.spaces.truncate(at + 1);
                return Ok(true);
            } else if foreign.root == name {
                self.spaces.truncate(at);
                return Ok(true);
            }
        }
        // The HTML around them, which this reader does not follow: an end tag
        // that may close an element of it closes the SVG or MathML too.
        if passed_point || matches!(name, "html" | "body") {
            return Ok(false);
        }
        Err(unsure_foreign())
    }

    /// Whether `name` (lowercased) names an SVG or MathML element open.
    fn names_foreign(&self, name: &str) -> bool {
        self.spaces.iter().any(|foreign| {
            foreign.root == name || (foreign.space != Space::Html && foreign.open.contains(name))
        })
    }
}

/// The refusal of markup whose SVG or MathML a browser may close where this
/// reader does not.
fn unsure_foreign() -> Error {
    Error::malformed(
        "a browser may close the SVG or MathML here otherwise than this reader, \
         reading what follows in another vocabulary",
    )
}

/// Close the HTML elements innermost in `open` whose end the start tag `name`
/// implies, as a second `<p>` ends the first.
fn close_implied<T>(open: &mut OpenElements<T>, name: &str) {
    while open
        .last()
        .is_some_and(|(open, _)| html::closes(open, name))
    {
        open.pop();
    }
}

/// Follow the HTML start tag `name` (lowercased) in the HTML elements `open`:
/// close those whose end it implies, and note where it may close more, which
/// leaves `open` no longer `exact`ly what a browser has open.
fn start_html(open: &mut OpenElements, exact: &mut bool, name: &str) {
    close_implied(open, name);
    if html::may_close_more(name, open) {
        *exact = false;
    }
}

/// Follow the HTML end tag `name` (lowercased) in the HTML elements `open`:
/// close the innermost of its name with what is open inside it, and note where
/// a browser may close otherwise, which leaves `open` no longer `exact`ly what
/// it has open. Returns whether one was open.
fn end_html(open: &mut OpenElements, exact: &mut bool, name: &str) -> bool {
    if !open.contains(name) {
        return false;
    }
    let above = open.innermost_first().map(|(open, ())| open.as_str());
    if !html::closes_cleanly(name, above.take_while(|open| *open != name)) {
        *exact = false;
    }
    open.close(name)
}

/// An element being left out with its subtree: its lowercased name, the
/// vocabulary its content is read in, and the elements open inside it, so its
/// own end tag is told from theirs.
struct Region {
    name: String,
    space: Space,
    /// The dialect the document is read in.
    dialect: Dialect,
    open: OpenElements<Space>,
    /// The text element, open in it or itself, whose body a browser reads as
    /// text up to its end tag.
    text: Option<&'static str>,
    /// Whether end tags close what they name, as read when `open` had seen this
    /// many changes.
    closes_read: (u64, HashMap<String, bool>),
    /// Whether the end tags of elements open around it are kept from closing
    /// it by it or what is open between them, which holds while it lasts.
    around_read: HashMap<String, bool>,
}

impl Region {
    /// The subtree of the HTML element `opening` starts. A root's content is
    /// read in its own vocabulary, so an HTML element in it ends it as it would
    /// end the kept root.
    fn opened(opening: &Opening) -> Self {
        let mut region = Self::new(opening.name.clone(), opening.own, Dialect::Html);
        if opening.own == Space::Html {
            region.text = html::text_element(&region.name);
        }
        region
    }

    fn new(name: String, space: Space, dialect: Dialect) -> Self {
        Self {
            name,
            space,
            dialect,
            open: OpenElements::new(),
            text: None,
            closes_read: (0, HashMap::new()),
            around_read: HashMap::new(),
        }
    }

    /// The element whose content is being read, with its vocabulary: the
    /// innermost one open in it, else itself.
    fn current(&self) -> (&str, Space) {
        self.open
            .last()
            .map_or((self.name.as_str(), self.space), |(name, space)| {
                (name.as_str(), *space)
            })
    }

    /// Follow `event`, read from `raw` and ending the element `end` if an end
    /// tag, inside the element, which ends at its own end tag past the elements
    /// opened inside it, or where a browser ends it without one:
    ///
    /// - in HTML, at a start tag that closes it when nothing inside it is open
    ///   (`<p hidden>a<p>b` closes the first paragraph);
    /// - in SVG or MathML, at an element that breaks out to HTML, unless an
    ///   element inside it reads its content as HTML.
    ///
    /// Its own end tag does not end it past an element open in it that keeps a
    /// browser from reading the tag as its end. Read in HTML outside SVG and
    /// MathML, the HTML elements open `around` it (and whether that is exactly
    /// what a browser has open) say when an end tag ends it from outside
    /// ([`ends_around`]).
    ///
    /// [`ends_around`]: Self::ends_around
    fn skip(
        &mut self,
        event: &Event<'_>,
        end: Option<&str>,
        raw: &str,
        around: Option<(&OpenElements, bool)>,
    ) -> Result<Skip> {
        if let Some((open, exact)) = around
            && self.ends_around(end, open, exact)
        {
            return Ok(Skip::Outside);
        }
        // Inside a text element, only its own end tag is markup.
        if let Some(text) = self.text {
            let ends = text != "plaintext" && end == Some(text);
            if !ends && !matches!(event, Event::Eof) {
                return Ok(Skip::Inside);
            }
            self.text = None;
        }
        match event {
            // An element left open by lenient HTML runs to the end of the
            // document.
            Event::Eof => Ok(Skip::End),
            Event::Start(e) | Event::Empty(e) if self.dialect == Dialect::Html => {
                let tag = e.html5_tag(raw)?;
                let name = tag.name.to_ascii_lowercase();
                if html::breaks_out(self.current().1, &name, &tag.attributes) && self.break_out() {
                    return Ok(Skip::Outside);
                }
                let space = self.child_space(&name);
                if space == Space::Html && self.implied_end(&name) {
                    return Ok(Skip::Outside);
                }
                let opens = html::opens(space, &name, tag.self_closing);
                self.open_child(name, space, opens);
                Ok(Skip::Inside)
            }
            Event::Start(e) => {
                let space = self.space;
                self.open.push(tag_name(e, raw, Dialect::Xml)?, space);
                Ok(Skip::Inside)
            }
            Event::End(_) => {
                let name = end.unwrap_or_default();
                let inside = self.open.contains(name);
                if !inside && name != self.name || !self.closes(name, inside) {
                    return Ok(Skip::Inside);
                }
                if inside {
                    self.open.close(name);
                    return Ok(Skip::Inside);
                }
                Ok(Skip::Last)
            }
            _ => Ok(Skip::Inside),
        }
    }

    /// Whether the HTML end tag `end`, naming neither it nor an element open in
    /// it, ends it: it names an element of `around`, the HTML elements open
    /// around it and `exact`ly what a browser has open, which a browser closes
    /// with everything inside it, as a list's end tag ends a list item left
    /// open in it (`<ul><li hidden>a</ul>b`). Where `around` is unsure, it
    /// does not.
    fn ends_around(&mut self, end: Option<&str>, around: &OpenElements, exact: bool) -> bool {
        let Some(name) = end else {
            return false;
        };
        if !exact
            || self.text.is_some()
            || self.space != Space::Html
            || name == self.name
            || self.open.contains(name)
            || !around.contains(name)
        {
            return false;
        }
        let kept = match self.around_read.get(name) {
            Some(kept) => *kept,
            None => {
                let between = around
                    .innermost_first()
                    .map(|(open, ())| (open.as_str(), Space::Html))
                    .take_while(|(open, _)| *open != name);
                let own = (self.name.as_str(), Space::Html);
                let kept = html::keeps_open(name, Space::Html, iter::once(own).chain(between));
                self.around_read.insert(name.to_owned(), kept);
                kept
            }
        };
        !kept && self.closes(name, false)
    }

    /// Whether the end tag `name` (lowercased) closes the innermost element of
    /// its name open `inside` it, else the element itself, past what is open in
    /// it: unless that keeps a browser from reading the tag as its end, which
    /// it then ignores.
    fn closes(&mut self, name: &str, inside: bool) -> bool {
        // Known while nothing has opened or closed since it was read.
        let changes = self.open.changes();
        if self.closes_read.0 != changes {
            self.closes_read = (changes, HashMap::new());
        }
        if let Some(closes) = self.closes_read.1.get(name) {
            return *closes;
        }
        let mut target = self.space;
        let mut above = Vec::new();
        for (open, space) in self.open.innermost_first() {
            if inside && open == name {
                target = *space;
                break;
            }
            above.push((open.as_str(), *space));
        }
        let closes = !html::keeps_open(name, target, above);
        self.closes_read.1.insert(name.to_owned(), closes);
        closes
    }

    /// Close what an HTML element breaking out of SVG or MathML closes: the
    /// foreign elements open in it, up to one that reads its content as HTML.
    /// Returns whether that ends the element itself.
    fn break_out(&mut self) -> bool {
        while let Some((open, space)) = self.open.last()
            && *space != Space::Html
            && !html::integration_point(*space, open)
        {
            self.open.pop();
        }
        self.open.is_empty()
            && self.space != Space::Html
            && !html::integration_point(self.space, &self.name)
    }

    /// The vocabulary the element `name` (lowercased) started in it reads its
    /// content in: HTML where the current element reads its content as HTML,
    /// but for an `svg` or `math` root; else the current element's, but for an
    /// `svg` in a MathML `annotation-xml`.
    fn child_space(&self, name: &str) -> Space {
        let (current, current_space) = self.current();
        let as_html = current_space == Space::Html
            || (html::integration_point(current_space, current)
                && !(current_space == Space::Math && html::stays_math(name)));
        if as_html {
            html::enters(name).unwrap_or(Space::Html)
        } else if name == "svg" && current == "annotation-xml" {
            Space::Svg
        } else {
            current_space
        }
    }

    /// Close the elements open in it whose end the HTML start tag `name`
    /// (lowercased) implies, void or self-closed as it may be. Returns whether
    /// that leaves nothing open and `name` implies the element's own end too
    /// (`<p hidden>a<p>b`).
    fn implied_end(&mut self, name: &str) -> bool {
        close_implied(&mut self.open, name);
        self.space == Space::Html && self.open.is_empty() && html::closes(&self.name, name)
    }

    /// Open the element `name`, whose content is read in `space`, in it when it
    /// `opens`; an HTML text element's body is then read as text.
    fn open_child(&mut self, name: String, space: Space, opens: bool) {
        if !opens {
            return;
        }
        if space == Space::Html
            && let Some(text) = html::text_element(&name)
        {
            self.text = Some(text);
        }
        self.open.push(name, space);
    }
}

/// An element never displayed being kept: where it ends is followed as a
/// [`Region`] is, while what it holds is rebuilt.
struct Hidden {
    region: Region,
    /// Where its start tag begins in the output.
    start: usize,
}

/// A `<style>` element being read: where its start tag begins in the output,
/// its text so far, and whether a browser reads its body `as_text` (in HTML) or
/// as markup (in SVG).
struct StyleSheet {
    start: usize,
    css: String,
    as_text: bool,
}

/// SVG or MathML entered by its root element, or HTML read inside an element of
/// theirs, and the elements open in it.
struct Foreign {
    space: Space,
    root: String,
    /// The elements open inside the root, innermost last: SVG or MathML, or
    /// under HTML read inside an element, HTML (and an `mglyph`), so what is
    /// started right in that element is told apart.
    open: OpenElements,
    /// Under HTML read inside an element: whether `open` is what a browser has
    /// open, which it is not once a tag may have closed otherwise.
    exact: bool,
}

impl Foreign {
    fn new(space: Space, root: String) -> Self {
        Self {
            space,
            root,
            open: OpenElements::new(),
            exact: true,
        }
    }
}

/// The construct `event`, read `in_foreign` (right in an SVG or MathML
/// element) or not, is, when a browser ends it before quick-xml does, so what
/// quick-xml reads as inside it renders: a comment a browser closes abruptly
/// (`<!-->`, `<!--->`) or at `--!>`, and, with a `>` inside, a document type,
/// or what a browser reads as a comment ended at its first `>`: a processing
/// instruction or declaration, and a CDATA section outside SVG and MathML.
fn ends_early(event: &Event<'_>, in_foreign: bool) -> Option<&'static str> {
    match event {
        Event::Comment(text) => {
            let text: &str = text.as_ref();
            (text.starts_with('>') || text.starts_with("->") || text.contains("--!>"))
                .then_some("comment")
        }
        Event::DocType(text) => text.as_ref().contains('>').then_some("document type"),
        Event::CData(text) if !in_foreign => text.as_ref().contains('>').then_some("CDATA section"),
        Event::PI(text) => text
            .as_ref()
            .contains('>')
            .then_some("processing instruction"),
        Event::Decl(text) => text.as_ref().contains('>').then_some("declaration"),
        _ => None,
    }
}

/// Refuse the `text` of the HTML element `name` (lowercased), read as text,
/// when it holds an end tag a browser ends that body at.
fn check_text_end(text: &str, name: &str) -> Result<()> {
    if ends_text(text, name) {
        return Err(Error::malformed(format!(
            "a browser ends this HTML <{name}> at a `</{name}` inside markup, so what follows it renders"
        )));
    }
    Ok(())
}

/// Whether `text` holds an end tag for the element `name` (lowercased), in any
/// case: its name followed by HTML whitespace, a `/`, a `>`, or the end of
/// `text`.
fn ends_text(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    let len = name.len() + 2;
    bytes.windows(len).enumerate().any(|(at, window)| {
        window.starts_with(b"</")
            && window[2..].eq_ignore_ascii_case(name.as_bytes())
            && bytes
                .get(at + len)
                .is_none_or(|b| matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>'))
    })
}

/// Whether the namespace `uri`, as written, is XInclude's once its character
/// references are decoded.
fn is_xinclude(uri: &str) -> Result<bool> {
    if !uri.contains('&') {
        return Ok(uri == XINCLUDE);
    }
    let decoded = quick_xml::escape::unescape(uri)
        .map_err(|e| malformed_markup(format_args!("namespace {e}")))?;
    Ok(decoded == XINCLUDE)
}

/// Whether a comment's `text` is a conditional comment (`[if IE]>…`), markup an
/// old browser parses and runs.
fn is_conditional(text: &str) -> bool {
    text.trim_start().starts_with("[if")
}

#[cfg(test)]
mod tests;
