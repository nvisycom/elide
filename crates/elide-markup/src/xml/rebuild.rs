//! The XML rebuild: the document as parsed, without what a reader would fetch
//! or run.

use std::fmt::Display;
use std::ops::Range;

use elide_core::content::{ContentClass, EffectiveContentPolicy};
use elide_core::{Error, Result};
use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};

use super::tag::start_tag;
use crate::engine::Rules;
use crate::engine::markup::Markup;
use crate::engine::output::{BOM, Mode, Output};

/// The XInclude namespace, whose `include` element pulls in another document.
const XINCLUDE: &str = "http://www.w3.org/2001/XInclude";

/// The delimiters of a comment.
const COMMENT_OPEN: &str = "<!--";
const COMMENT_CLOSE: &str = "-->";

/// The delimiters of a CDATA section.
const CDATA_OPEN: &str = "<![CDATA[";
const CDATA_CLOSE: &str = "]]>";

/// `raw` rebuilt under `rules`, recording what `mode` says.
pub(super) fn written(raw: &str, rules: Rules<'_>, mode: Mode) -> Result<Output> {
    let mut rebuild = Rebuild {
        raw,
        policy: rules.policy,
        out: Output::new(mode, raw.len()),
        run: None,
        dropping: None,
        depth: 0,
    };
    rebuild.run()?;
    Ok(rebuild.out)
}

/// One rebuild of a document: the source, what has been written, and where the
/// reader is.
struct Rebuild<'a> {
    raw: &'a str,
    policy: EffectiveContentPolicy,
    out: Output,
    /// The text written since anything else was, read as one run: what is
    /// left out between two texts joins them.
    run: Option<Range<usize>>,
    /// How many elements are open in the XInclude being left out, if one is.
    dropping: Option<usize>,
    /// How many elements are open.
    depth: usize,
}

impl Rebuild<'_> {
    fn run(&mut self) -> Result<()> {
        let raw = self.raw;
        let mut reader = NsReader::from_str(raw);
        // quick-xml reports positions past a leading BOM, which is copied
        // ahead of the document.
        let mut spans = EventSpans::new(raw);
        self.copy(0..spans.bom);
        loop {
            let event = reader.read_event().map_err(malformed)?;
            let span = spans.next(reader.buffer_position());
            if matches!(event, Event::Eof) {
                break;
            }
            if self.skip(&event) {
                continue;
            }
            let xinclude = match &event {
                Event::Start(e) | Event::Empty(e) => {
                    match reader.resolver().resolve_element(e.name()).0 {
                        ResolveResult::Bound(Namespace(uri)) => is_xinclude(uri)?,
                        _ => false,
                    }
                }
                _ => false,
            };
            self.event(event, span, xinclude)?;
        }
        self.end_run();
        Ok(())
    }

    /// Whether `event` is inside the XInclude being left out, keeping count of
    /// the elements open in it.
    fn skip(&mut self, event: &Event<'_>) -> bool {
        let Some(depth) = self.dropping.as_mut() else {
            return false;
        };
        match event {
            Event::Start(_) => *depth += 1,
            Event::End(_) => {
                *depth -= 1;
                if *depth == 0 {
                    self.dropping = None;
                }
            }
            _ => {}
        }
        true
    }

    /// Write what the `event` at `span` keeps, an element that starts an
    /// `xinclude` left out.
    fn event(&mut self, event: Event<'_>, span: Range<usize>, xinclude: bool) -> Result<()> {
        match event {
            Event::Eof => {}
            Event::Text(_) => self.copy_text(span),
            Event::GeneralRef(_) => {
                let at = self.copy(span).start;
                self.extend_run(at);
            }
            Event::CData(_) => {
                let written = self.copy_markup(span);
                let inner = written.start + CDATA_OPEN.len()..written.end - CDATA_CLOSE.len();
                self.out.mark(Markup::Cdata { inner });
            }
            Event::Decl(_) => {
                self.copy_markup(span);
            }
            Event::PI(instruction) => {
                self.out
                    .record(if instruction.target() == "xml-stylesheet" {
                        ContentClass::Link
                    } else {
                        ContentClass::ApplicationData
                    })
            }
            Event::DocType(doctype) => {
                check_doctype(doctype.as_ref())?;
                self.out.record(ContentClass::ApplicationData);
            }
            Event::Comment(_) if self.policy.keeps(ContentClass::Comment) => {
                let unit = self.copy_markup(span);
                let inner = unit.start + COMMENT_OPEN.len()..unit.end - COMMENT_CLOSE.len();
                self.out.mark(Markup::Comment { inner, unit });
            }
            Event::Comment(_) => self.out.record(ContentClass::Comment),
            Event::Start(_) | Event::Empty(_) if xinclude => {
                self.leave_out_xinclude(matches!(event, Event::Start(_)))?;
            }
            Event::Start(e) => {
                self.depth += 1;
                self.start(span, &e, false)?;
            }
            Event::Empty(e) => self.start(span, &e, true)?,
            Event::End(_) => {
                self.depth = self.depth.saturating_sub(1);
                self.copy_markup(span);
                self.out.mark(Markup::Close);
            }
        }
        Ok(())
    }

    /// Leave out the XInclude starting here, with what it holds when `holds`
    /// says it holds any.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] for an XInclude document element, which
    /// leaves no document.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn leave_out_xinclude(&mut self, holds: bool) -> Result<()> {
        if self.depth == 0 {
            return Err(Error::malformed(
                "the XML document element is an XInclude, which leaves no document",
            ));
        }
        self.out.record(ContentClass::Link);
        if holds {
            self.dropping = Some(1);
        }
        Ok(())
    }

    /// Write the source at `from`, mapped onto it, returning where it was
    /// written.
    fn copy(&mut self, from: Range<usize>) -> Range<usize> {
        self.out.copy(&self.raw[from.clone()], from)
    }

    /// Copy the markup at `span`, which ends the text run before it.
    fn copy_markup(&mut self, span: Range<usize>) -> Range<usize> {
        self.end_run();
        self.copy(span)
    }

    /// Record the text run written since anything else was.
    fn end_run(&mut self) {
        if let Some(range) = self.run.take() {
            self.out.mark(Markup::Text { range, class: None });
        }
    }

    /// Read what was written from `at` on as text, in the run before it.
    fn extend_run(&mut self, at: usize) {
        let end = self.out.text.len();
        self.run = Some(self.run.take().map_or(at..end, |run| run.start..end));
    }

    /// Copy the start tag at `span`, of an element holding content unless
    /// `empty`, and record it and its attributes.
    fn start(&mut self, span: Range<usize>, e: &BytesStart<'_>, empty: bool) -> Result<()> {
        if !self.out.is_full() {
            self.copy_markup(span);
            return Ok(());
        }
        let tag = start_tag(self.raw, e)?;
        let written = self.copy_markup(span.clone());
        // The tag is copied whole, so what it holds moves with it.
        let moved = |range: Range<usize>| {
            range.start - span.start + written.start..range.end - span.start + written.start
        };
        self.out.mark(Markup::Open {
            name: tag.name,
            tag: written.clone(),
            void: empty,
        });
        for attribute in tag.attributes {
            self.out.mark(Markup::Attribute {
                name: moved(attribute.name),
                value: moved(attribute.value),
                class: None,
            });
        }
        Ok(())
    }

    /// Copy the text at `span`. A `]]>` is not allowed in text, so where a
    /// removal joins `]` to `]>` its `>` is written as a reference.
    fn copy_text(&mut self, span: Range<usize>) {
        let at = self.out.text.len();
        let text = &self.raw[span.clone()];
        let before = self
            .out
            .text
            .bytes()
            .rev()
            .take(2)
            .take_while(|&b| b == b']')
            .count();
        let lead = text.bytes().take_while(|&b| b == b']').count();
        if before > 0 && before + lead >= 2 && text.as_bytes().get(lead) == Some(&b'>') {
            let gt = span.start + lead;
            self.copy(span.start..gt);
            self.out.write_entity("&gt;", gt..gt + 1);
            self.copy(gt + 1..span.end);
        } else {
            self.copy(span);
        }
        self.extend_run(at);
    }
}

/// Refuse a document type whose text detection would not see: one that
/// declares entities, or names an external one a consumer fetches.
fn check_doctype(doctype: &str) -> Result<()> {
    if doctype.contains("<!ENTITY") {
        return Err(Error::malformed(
            "XML document type declares entities, whose text would bypass detection",
        ));
    }
    if doctype.contains("SYSTEM") || doctype.contains("PUBLIC") {
        return Err(Error::malformed(
            "XML document type names an external one, whose text would bypass detection",
        ));
    }
    Ok(())
}

/// Whether the namespace `uri`, as written, is XInclude's once its character
/// references are decoded.
fn is_xinclude(uri: &str) -> Result<bool> {
    if !uri.contains('&') {
        return Ok(uri == XINCLUDE);
    }
    let decoded =
        quick_xml::escape::unescape(uri).map_err(|e| malformed(format_args!("namespace {e}")))?;
    Ok(decoded == XINCLUDE)
}

/// The error for XML quick-xml cannot read.
fn malformed(e: impl Display) -> Error {
    Error::malformed(format!("malformed XML: {e}"))
}

/// The source span of each event a reader reads, in order.
///
/// quick-xml reports positions relative to the text *after* a leading BOM, but
/// spans index the original bytes, so each is shifted past the BOM.
struct EventSpans {
    /// The byte length of the leading BOM, which no event spans.
    bom: usize,
    last: usize,
}

impl EventSpans {
    /// The spans of the events read from `raw`.
    fn new(raw: &str) -> Self {
        let bom = if raw.starts_with(BOM) {
            BOM.len_utf8()
        } else {
            0
        };
        Self { bom, last: bom }
    }

    /// The span of the event just read, which the reader's buffer `position`
    /// ends.
    fn next(&mut self, position: u64) -> Range<usize> {
        let span = self.last..position as usize + self.bom;
        self.last = span.end;
        span
    }
}
