//! [`edit`]: rewrite an XML part's elements and attributes by namespace-aware
//! rules.
//!
//! An OOXML part is sanitized by cutting byte ranges out of its source: an
//! element removed with its subtree, an element unwrapped (its tags gone, its
//! children kept, each declaring again the namespaces the tags declared), an
//! attribute removed from a start tag, or an attribute's value replaced with a
//! neutral one. Nothing is re-serialized, so formatting, namespace
//! declarations, and every untouched element round-trip exactly. Element and
//! attribute names are matched by namespace URI, never by prefix, so a part
//! that binds `w:` to an unusual prefix is still recognized; a URI written with
//! a reference is matched as the URI it spells, and a strict namespace is
//! matched as its transitional twin, so a strict part is edited as a
//! transitional one: every [`Name`] a [`Rules`] sees is already mapped.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Display;
use std::ops::Range;

use elide_codec::extract::{OffsetMap, OffsetRun};
use elide_core::content::ContentKind;
use elide_core::{Error, Result};
use elide_markup::joined_close;
use quick_xml::events::attributes::Attribute as XmlAttribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::{NsReader, Reader};

use crate::opc::package::archive::MAX_PART_BYTES;
use crate::opc::xml::ns::transitional;
use crate::opc::{attribute_value, malformed_xml};

/// A namespace-qualified element or attribute name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Name<'a> {
    /// The bound namespace URI, a strict one as its transitional twin, or
    /// `None` when the name is in no namespace.
    pub(crate) namespace: Option<&'a str>,
    /// The local name.
    pub(crate) local: &'a str,
}

impl Name<'_> {
    /// Whether this is `local` in `namespace`.
    pub(crate) fn is(&self, namespace: &str, local: &str) -> bool {
        self.namespace == Some(namespace) && self.local == local
    }

    /// Whether this is in `namespace`.
    fn in_namespace(&self, namespace: &str) -> bool {
        self.namespace == Some(namespace)
    }
}

/// One attribute of a start tag: its name and its value as written (still
/// escaped).
#[derive(Debug, Clone)]
pub(crate) struct Attribute<'a> {
    pub(crate) name: Name<'a>,
    pub(crate) value: &'a str,
    /// The attribute's byte range in the part, its leading whitespace included.
    extent: Range<usize>,
    /// The byte range of its value, inside the quotes.
    pub(crate) value_range: Range<usize>,
}

impl<'a> Attribute<'a> {
    /// The value of the attribute of `attributes` named `local`, in any
    /// namespace, as XML reads it: `None` when there is none, or it does not
    /// decode.
    pub(crate) fn value_of(attributes: &[Self], local: &str) -> Option<Cow<'a, str>> {
        let attribute = attributes
            .iter()
            .find(|attribute| attribute.name.local == local)?;
        attribute_value(attribute.value).ok()
    }
}

/// What an edit does with an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Keep the element (its attributes may still be removed).
    Keep,
    /// Remove the element with everything inside it.
    Remove,
    /// Remove the element's own tags, keeping its children in its place, each
    /// declaring again the namespaces the tags declared.
    Unwrap,
}

/// The decisions an [`edit`] asks of a format, for each element it meets.
pub(crate) trait Rules {
    /// The hidden content every removal these rules make is, or `None` for
    /// rules whose removals are not hidden content of their own (a cascade that
    /// follows another removal, or a check that removes nothing).
    fn content(&self) -> Option<ContentKind>;

    /// What to do with the element `name` carrying `attributes`: by default,
    /// keep it.
    fn element(&self, _name: Name<'_>, _attributes: &[Attribute<'_>]) -> Action {
        Action::Keep
    }

    /// Whether to remove `attribute` from a kept element `element`.
    fn removes_attribute(&self, _element: Name<'_>, _attribute: &Attribute<'_>) -> bool {
        false
    }

    /// The neutral value to give `attribute` of a kept element `element`, for
    /// one that cannot be removed. An attribute already holding it is left as
    /// it is, so a neutralized part edits to nothing.
    fn neutralizes_attribute(
        &self,
        _element: Name<'_>,
        _attribute: &Attribute<'_>,
    ) -> Option<&'static str> {
        None
    }
}

/// The first of what a [`Rules`] looks for, recorded through the shared
/// reference its methods take: a check reports the first offence it meets.
#[derive(Debug, Default)]
pub(crate) struct FirstSeen(RefCell<Option<String>>);

impl FirstSeen {
    /// Record the value `value` makes, unless one already is; `value` is called
    /// only then.
    pub(crate) fn record(&self, value: impl FnOnce() -> String) {
        self.0.borrow_mut().get_or_insert_with(value);
    }

    /// The value recorded first, if any.
    pub(crate) fn get(&self) -> Option<String> {
        self.0.borrow().clone()
    }
}

/// One edit of an XML part, naming the hidden content it removes. Every
/// [`Rules`] is one, applied by [`edit`]; an edit that must see inside an
/// element before cutting it implements this directly.
pub(crate) trait Edit {
    /// The hidden content every removal this edit makes is, or `None` (as
    /// [`Rules::content`]).
    fn content(&self) -> Option<ContentKind>;

    /// `raw` edited, or `None` when the edit changes nothing.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if `raw` is not well-formed XML.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn apply(&self, raw: &str) -> Result<Option<Edited>>;
}

/// The XML comments of a part. Nothing in a package reads one and no reader of
/// the document sees it, so it goes whatever the policy.
pub(crate) struct XmlComments;

impl Edit for XmlComments {
    fn content(&self) -> Option<ContentKind> {
        Some(ContentKind::Undisplayed)
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        if !raw.contains("<!--") {
            return Ok(None);
        }
        Edited::cutting_events(raw, |event| matches!(event, Event::Comment(_)))
    }
}

impl<R: Rules> Edit for R {
    fn content(&self) -> Option<ContentKind> {
        Rules::content(self)
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        edit(raw, self)
    }
}

/// A namespace-qualified name to match: `(namespace URI, local name)`.
type QName = (&'static str, &'static str);

/// How the local name of an element or an attribute is matched.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Local {
    /// Exactly this local name.
    Exact(&'static str),
    /// Any local name starting with this prefix.
    Prefix(&'static str),
    /// Any local name.
    Any,
}

impl Local {
    /// Whether `local` is matched.
    pub(crate) fn matches(self, local: &str) -> bool {
        match self {
            Self::Exact(exact) => local == exact,
            Self::Prefix(prefix) => local.starts_with(prefix),
            Self::Any => true,
        }
    }
}

/// [`Rules`] declared as name lists: elements to remove, elements to unwrap,
/// and attributes (by namespace and local-name match) to remove from every
/// element kept, all of them the one item of hidden content `content`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Declared {
    pub(crate) content: ContentKind,
    pub(crate) remove: &'static [QName],
    pub(crate) unwrap: &'static [QName],
    pub(crate) attributes: &'static [(&'static str, Local)],
}

impl Declared {
    /// Rules removing the elements `remove`, the hidden content `content`.
    pub(crate) const fn removing(content: ContentKind, remove: &'static [QName]) -> Self {
        Self {
            content,
            remove,
            unwrap: &[],
            attributes: &[],
        }
    }

    /// These rules, also removing the attributes `attributes` from every
    /// element kept.
    pub(crate) const fn with_attributes(
        mut self,
        attributes: &'static [(&'static str, Local)],
    ) -> Self {
        self.attributes = attributes;
        self
    }
}

impl Rules for Declared {
    fn content(&self) -> Option<ContentKind> {
        Some(self.content)
    }

    fn element(&self, name: Name<'_>, _attributes: &[Attribute<'_>]) -> Action {
        let matches = |list: &[QName]| {
            list.iter()
                .any(|&(namespace, local)| name.is(namespace, local))
        };
        if matches(self.remove) {
            Action::Remove
        } else if matches(self.unwrap) {
            Action::Unwrap
        } else {
            Action::Keep
        }
    }

    fn removes_attribute(&self, _element: Name<'_>, attribute: &Attribute<'_>) -> bool {
        self.attributes.iter().any(|&(namespace, local)| {
            attribute.name.in_namespace(namespace) && local.matches(attribute.name.local)
        })
    }
}

/// How deep elements may nest before a part is refused. Real OOXML nests a few
/// dozen levels at most (a table in a text box in a table); bounding it keeps
/// every reader of the part, ours and the consumer's, within a bounded stack.
const MAX_DEPTH: usize = 256;

/// Check that `raw` is a part this crate can read safely: well-formed, nested
/// within [`MAX_DEPTH`], and with no document type declaration.
///
/// # Errors
///
/// As [`edit`].
pub(crate) fn check(raw: &str) -> Result<()> {
    edit(raw, &Unchanged).map(|_| ())
}

/// Rules that change nothing, for a structural [`check`].
struct Unchanged;

impl Rules for Unchanged {
    fn content(&self) -> Option<ContentKind> {
        None
    }
}

/// One change to a part's text: the byte range `range` replaced with `with`
/// (nothing for a removal, text for an insertion where the range is empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cut<S = String> {
    pub(crate) range: Range<usize>,
    pub(crate) with: S,
}

impl<S> Cut<S> {
    /// `range` replaced with `with`.
    pub(crate) fn new(range: Range<usize>, with: S) -> Self {
        Self { range, with }
    }

    /// The order cuts are applied in: by where they start, an insertion ahead
    /// of a cut starting where it does.
    fn order(&self) -> (usize, usize) {
        (self.range.start, self.range.end)
    }
}

impl<S: Default> Cut<S> {
    /// `range` removed, replaced with nothing.
    pub(crate) fn remove(range: Range<usize>) -> Self {
        Self::new(range, S::default())
    }
}

/// A part as an [`Edit`] changed it: its new text, and how many items the edit
/// changed (an element removed or unwrapped, an attribute removed or given a
/// neutral value, an event cut, as the edit counts them).
#[derive(Debug)]
pub(crate) struct Edited {
    /// The new text, and the map from it back onto the text the edit changed.
    pub(crate) spliced: Spliced,
    pub(crate) count: usize,
}

impl Edited {
    /// `raw` with `cuts` [spliced], `count` items changed, or `None` when
    /// there are no cuts.
    ///
    /// [spliced]: Spliced::new
    pub(crate) fn from_cuts<S: AsRef<str>>(
        raw: &str,
        cuts: Vec<Cut<S>>,
        count: usize,
    ) -> Option<Self> {
        (!cuts.is_empty()).then(|| Self {
            spliced: Spliced::new(raw, cuts),
            count,
        })
    }

    /// `raw` without each event `picks` picks, each counted, or `None` when it
    /// picks none.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if `raw` is not well-formed XML.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn cutting_events(
        raw: &str,
        picks: impl Fn(&Event<'_>) -> bool,
    ) -> Result<Option<Self>> {
        let mut reader = SpannedReader::new(raw);
        let mut spans = Vec::new();
        loop {
            let (event, span) = reader.read_event().map_err(malformed_xml)?;
            if matches!(event, Event::Eof) {
                break;
            }
            if picks(&event) {
                spans.push(span);
            }
        }
        Ok(Self::removing(raw, spans))
    }

    /// `raw` without `ranges`, each one item changed, or `None` when there are
    /// none. The ranges may nest.
    pub(crate) fn removing(raw: &str, ranges: Vec<Range<usize>>) -> Option<Self> {
        let count = ranges.len();
        let cuts: Vec<Cut<&str>> = ranges.into_iter().map(Cut::remove).collect();
        Self::from_cuts(raw, cuts, count)
    }
}

/// `raw` as `edit` changes it, for a test whose edit changes something.
///
/// # Panics
///
/// When the edit fails or changes nothing.
#[cfg(test)]
pub(crate) fn expect_edit(raw: &str, edit: &(impl Edit + ?Sized)) -> Edited {
    edit.apply(raw)
        .unwrap()
        .expect("the edit changes the document")
}

/// `raw` edited by `rules`, or `None` when the rules change nothing.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if `raw` is not well-formed XML, nests past
/// [`MAX_DEPTH`], or declares a document type: a DTD's entities expand into
/// text no extraction reads, and OOXML never uses one.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn edit(raw: &str, rules: &dyn Rules) -> Result<Option<Edited>> {
    let mut reader = SpannedReader::new_ns(raw);
    // Each byte range cut, and what takes its place (nothing, a neutral
    // attribute value, or the namespaces an unwrapped element declared).
    let mut cuts: Vec<Cut<Cow<'_, str>>> = Vec::new();
    let mut growth = Growth::new(raw, MAX_PART_BYTES);
    // Elements and attributes removed, unwrapped, or neutralized; an unwrapped
    // element's end tag is cut too, but it is one element.
    let mut count = 0;
    // The open elements, to know what an end tag closes.
    let mut open: Vec<Opened> = Vec::new();
    // The namespace declarations the open unwrapped elements carried, as
    // (attribute name, source), innermost last: the children of an unwrapped
    // element declare them again.
    let mut carried: Vec<(&str, &str)> = Vec::new();
    // A removed element in progress.
    let mut removing: Option<Skipped> = None;

    loop {
        let resolved = reader.read_resolved_event().map_err(malformed_xml)?;
        refuse_doctype(&resolved.event)?;
        if Skipped::skip(&mut removing, &resolved.event, resolved.span.end, &mut cuts)? {
            continue;
        }
        match resolved.event {
            Event::Eof => break,
            Event::Start(ref e) | Event::Empty(ref e) => {
                let is_start = matches!(resolved.event, Event::Start(_));
                if is_start && open.len() >= MAX_DEPTH {
                    return Err(malformed_xml("elements nest too deep"));
                }
                let local = e.local_name();
                let name = Name {
                    namespace: resolved.namespace.as_deref().map(transitional),
                    local: local.into_inner(),
                };
                let namespaces = attribute_namespaces(&reader.reader, e)?;
                let attributes = attributes(&namespaces, raw, e)?;
                // Where what the unwrapped element around this one carried
                // begins, its later bindings shadowing the earlier.
                let around = match open.last() {
                    Some(opened) if opened.action == Action::Unwrap => opened.carried_from,
                    _ => carried.len(),
                };
                let own_from = carried.len();
                let mut carried_from = own_from;
                let action = rules.element(name, &attributes);
                match action {
                    Action::Remove => {
                        removing = Skipped::begin(resolved.span, is_start, &mut cuts);
                        count += 1;
                    }
                    // The tags go, the namespaces they declare carried to the
                    // children they held.
                    Action::Unwrap => {
                        cuts.push(Cut::remove(resolved.span.clone()));
                        count += 1;
                        if is_start {
                            carried_from = around;
                            carried.extend(declarations(raw, e)?);
                        }
                    }
                    Action::Keep => {
                        let missing = redeclared(&carried[around.min(carried.len())..], raw, e)?;
                        if !missing.is_empty() {
                            let at = resolved.span.start + 1 + e.name().as_ref().len();
                            cuts.push(Cut::new(at..at, Cow::Owned(missing)));
                            growth.count(&cuts)?;
                        }
                        for attribute in &attributes {
                            if rules.removes_attribute(name, attribute) {
                                cuts.push(Cut::remove(attribute.extent.clone()));
                                count += 1;
                            } else if let Some(neutral) =
                                rules.neutralizes_attribute(name, attribute)
                                && attribute.value != neutral
                            {
                                cuts.push(Cut::new(
                                    attribute.value_range.clone(),
                                    Cow::Borrowed(neutral),
                                ));
                                count += 1;
                            }
                        }
                    }
                }
                if is_start && action != Action::Remove {
                    open.push(Opened {
                        action,
                        carried_from,
                        own_from,
                    });
                }
            }
            Event::End(_) => {
                if let Some(closed) = open.pop() {
                    carried.truncate(closed.own_from);
                    if closed.action == Action::Unwrap {
                        cuts.push(Cut::remove(resolved.span));
                    }
                }
            }
            _ => {}
        }
    }

    // An attribute cut never overlaps another cut: an element removed whole is
    // cut before its attributes are looked at.
    Ok(Edited::from_cuts(raw, cuts, count))
}

/// An element open in an [`edit`]: what was done with it, and where in the
/// carried declarations those its children declare again, and those it carries
/// itself, begin.
struct Opened {
    action: Action,
    carried_from: usize,
    own_from: usize,
}

/// The namespace URI a resolved name is bound to, if any.
pub(crate) fn bound(resolved: &ResolveResult<'_>) -> Option<String> {
    namespace_of(resolved).map(Cow::into_owned)
}

/// The namespace URI a resolved name is bound to, if any. quick-xml reads a
/// declaration's value as written, so a reference in it is decoded here; the
/// declaration itself is left as written.
pub(crate) fn namespace_of<'r>(resolved: &ResolveResult<'r>) -> Option<Cow<'r, str>> {
    match resolved {
        ResolveResult::Bound(Namespace(uri)) if uri.contains(['&', '\t', '\n', '\r']) => {
            Some(attribute_value(uri).unwrap_or(Cow::Borrowed(uri)))
        }
        ResolveResult::Bound(Namespace(uri)) => Some(Cow::Borrowed(uri)),
        _ => None,
    }
}

/// The namespace of each attribute of `e`, resolved by `reader`.
fn attribute_namespaces<'r>(
    reader: &'r NsReader<&[u8]>,
    e: &BytesStart<'_>,
) -> Result<Vec<Option<Cow<'r, str>>>> {
    let mut out = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(malformed_xml)?;
        let (resolved, _) = reader.resolver().resolve_attribute(attr.key);
        out.push(namespace_of(&resolved));
    }
    Ok(out)
}

/// Every attribute of `e`, in the `namespaces` resolved for each, located in
/// `raw`.
fn attributes<'a>(
    namespaces: &'a [Option<Cow<'_, str>>],
    raw: &'a str,
    e: &'a BytesStart<'_>,
) -> Result<Vec<Attribute<'a>>> {
    let mut out = Vec::new();
    for (attr, namespace) in e.attributes().zip(namespaces) {
        let attr = attr.map_err(malformed_xml)?;
        let AttributeExtent { whole, value } = attribute_extent(raw, &attr)?;
        out.push(Attribute {
            name: Name {
                namespace: namespace.as_deref().map(transitional),
                local: attr.key.local_name().into_inner(),
            },
            value: &raw[value.clone()],
            extent: whole,
            value_range: value,
        });
    }
    Ok(out)
}

/// The local name of the element `e` opens, its prefix dropped (`dc:creator` is
/// `creator`).
pub(crate) fn local_name(e: &BytesStart<'_>) -> String {
    e.local_name().into_inner().to_owned()
}

/// The byte length of a leading UTF-8 BOM (`U+FEFF`), or 0 if absent. quick-xml
/// skips it and reports positions past it, so spans over the original bytes
/// must add it back.
pub(crate) fn bom_len(raw: &str) -> usize {
    const BOM: char = '\u{feff}';
    if raw.starts_with(BOM) {
        BOM.len_utf8()
    } else {
        0
    }
}

/// A quick-xml reader over a part that gives each event with its byte span in
/// the part's own bytes, a leading BOM included.
pub(crate) struct SpannedReader<R> {
    /// The reader, for what else it tells (a namespace resolver).
    pub(crate) reader: R,
    /// The byte length of the part's BOM, which quick-xml's positions leave
    /// out.
    bom: usize,
    /// Where the last event read ended.
    last: usize,
}

impl<R> SpannedReader<R> {
    /// `reader` over `raw`.
    fn over(reader: R, raw: &str) -> Self {
        let bom = bom_len(raw);
        Self {
            reader,
            bom,
            last: bom,
        }
    }

    /// The span of the event read up to the reader's `position`.
    fn span(&mut self, position: u64) -> Range<usize> {
        let span = self.last..position as usize + self.bom;
        self.last = span.end;
        span
    }
}

impl<'a> SpannedReader<Reader<&'a [u8]>> {
    /// A reader over `raw`.
    pub(crate) fn new(raw: &'a str) -> Self {
        Self::over(Reader::from_str(raw), raw)
    }

    /// The next event and its span.
    pub(crate) fn read_event(&mut self) -> quick_xml::Result<(Event<'a>, Range<usize>)> {
        let event = self.reader.read_event()?;
        let span = self.span(self.reader.buffer_position());
        Ok((event, span))
    }
}

impl<'a> SpannedReader<NsReader<&'a [u8]>> {
    /// A namespace-aware reader over `raw`.
    pub(crate) fn new_ns(raw: &'a str) -> Self {
        Self::over(NsReader::from_str(raw), raw)
    }

    /// The next event, the namespace URI its name is bound to, and its span.
    pub(crate) fn read_resolved_event(&mut self) -> quick_xml::Result<Resolved<'a>> {
        let (resolved, event) = self.reader.read_resolved_event()?;
        let namespace = bound(&resolved);
        let span = self.span(self.reader.buffer_position());
        Ok(Resolved {
            namespace,
            event,
            span,
        })
    }
}

/// An event as a namespace-aware [`SpannedReader`] reads it.
pub(crate) struct Resolved<'a> {
    /// The namespace URI the event's name is bound to.
    pub(crate) namespace: Option<String>,
    /// The event.
    pub(crate) event: Event<'a>,
    /// Its byte span in the part.
    pub(crate) span: Range<usize>,
}

/// A start tag as read: the element, the span of its tag, and whether it opens
/// an element (`<a>`) rather than closing itself (`<a/>`).
pub(crate) struct StartTag<'a, 'e> {
    /// The element the tag starts.
    pub(crate) e: &'a BytesStart<'e>,
    /// The span of the tag.
    pub(crate) span: Range<usize>,
    /// Whether it opens an element whose content follows.
    pub(crate) opens: bool,
}

/// An element being skipped with everything inside it, read event by event.
pub(crate) struct Skipped {
    /// Where its start tag begins.
    start: usize,
    /// How many elements are open inside it, itself included.
    depth: usize,
}

impl Skipped {
    /// The element whose start tag begins at `start`.
    pub(crate) fn new(start: usize) -> Self {
        Self { start, depth: 1 }
    }

    /// The element whose start tag begins at `start`, `depth` elements open
    /// inside it already, itself included.
    pub(crate) fn open(start: usize, depth: usize) -> Self {
        Self { start, depth }
    }

    /// Begin removing the element whose tag spans `span`: an empty one is cut
    /// into `cuts` now, a started one (`is_start`) is returned to skip to its
    /// end tag.
    pub(crate) fn begin<S: Default>(
        span: Range<usize>,
        is_start: bool,
        cuts: &mut Vec<Cut<S>>,
    ) -> Option<Self> {
        if is_start {
            Some(Self::new(span.start))
        } else {
            cuts.push(Cut::remove(span));
            None
        }
    }

    /// What a reader that removes elements does with each `event`, ending at
    /// `end`, once [`refuse_doctype`] has seen it: read an event inside the
    /// element `removing` skips, cutting the element whole into `cuts` once its
    /// end tag is read. `true` when the event was inside it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the part ends inside the element.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn skip<S: Default>(
        removing: &mut Option<Self>,
        event: &Event<'_>,
        end: usize,
        cuts: &mut Vec<Cut<S>>,
    ) -> Result<bool> {
        let Some(skipped) = removing else {
            return Ok(false);
        };
        if let Some(whole) = skipped.read(event, end)? {
            cuts.push(Cut::remove(whole));
            *removing = None;
        }
        Ok(true)
    }

    /// Read `event`, ending at `end`, inside the element: the element's whole
    /// span once its end tag is read, else `None`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the part ends inside it.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn read(&mut self, event: &Event<'_>, end: usize) -> Result<Option<Range<usize>>> {
        match event {
            Event::Start(_) => self.depth += 1,
            Event::End(_) => {
                self.depth -= 1;
                if self.depth == 0 {
                    return Ok(Some(self.start..end));
                }
            }
            Event::Eof => return Err(malformed_xml("unclosed element")),
            _ => {}
        }
        Ok(None)
    }
}

/// Refuse `event` if it is a document type declaration, which every reader that
/// rewrites a part checks each event for: a DTD's entities expand into text no
/// extraction reads, and OOXML never uses one.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] on a document type declaration.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(crate) fn refuse_doctype(event: &Event<'_>) -> Result<()> {
    if matches!(event, Event::DocType(_)) {
        return Err(malformed_xml("a document type declaration"));
    }
    Ok(())
}

/// A spliced text, and the map from it back onto what it was spliced from.
#[derive(Debug)]
pub(crate) struct Spliced {
    pub(crate) text: String,
    /// Each kept stretch one-for-one onto where it was, and what a cut wrote
    /// atomically onto all it replaced. What a cut only removed or only
    /// inserted has nothing on the other side, so no run maps it.
    pub(crate) map: OffsetMap,
}

impl Spliced {
    /// `raw` with each of `cuts` replaced by its text.
    ///
    /// Cuts apply in order of where they start (an insertion ahead of a cut
    /// starting where it does). A cut may nest in or overlap one before it:
    /// only the part past what is already cut goes, and its text is still
    /// written.
    ///
    /// A `]]>` is not allowed in text, so where a cut joins `]` to `]>` its
    /// `>` is written as a reference; no tag ends in `]`, so such a join is
    /// always in text.
    pub(crate) fn new<S: AsRef<str>>(raw: &str, cuts: Vec<Cut<S>>) -> Self {
        Splicer::new(raw).splice(cuts)
    }

    /// [`new`] for cuts that must not overlap, into the part `part`, checked
    /// first with [`check_cuts`].
    ///
    /// # Errors
    ///
    /// As [`check_cuts`].
    ///
    /// [`new`]: Self::new
    pub(crate) fn checked<S: AsRef<str>>(
        raw: &str,
        part: impl Display,
        mut cuts: Vec<Cut<S>>,
    ) -> Result<Self> {
        cuts.sort_by_key(Cut::order);
        check_cuts(raw, part, cuts.iter().map(|cut| cut.range.clone()))?;
        Ok(Self::new(raw, cuts))
    }
}

/// A splice of `raw` being written, and where each stretch of it came from.
struct Splicer<'a> {
    raw: &'a str,
    out: String,
    runs: Vec<OffsetRun>,
}

impl<'a> Splicer<'a> {
    fn new(raw: &'a str) -> Self {
        Self {
            raw,
            out: String::with_capacity(raw.len()),
            runs: Vec::new(),
        }
    }

    fn splice<S: AsRef<str>>(mut self, mut cuts: Vec<Cut<S>>) -> Spliced {
        cuts.sort_by_key(Cut::order);
        self.runs.reserve(2 * cuts.len() + 1);
        let mut cursor = 0;
        for Cut { range, with } in cuts {
            let start = range.start.max(cursor);
            self.keep(cursor..start);
            cursor = range.end.max(cursor);
            self.write(with.as_ref(), start..cursor);
        }
        self.keep(cursor..self.raw.len());
        Spliced {
            text: self.out,
            map: OffsetMap::new(self.runs),
        }
    }

    /// Keep the stretch `kept` of `raw`, its `>` written as a reference where
    /// it closes a `]]>` with what is written before it.
    fn keep(&mut self, kept: Range<usize>) {
        if let Some(lead) = joined_close(&self.out, &self.raw[kept.clone()]) {
            let gt = kept.start + lead;
            self.copy(kept.start..gt);
            self.write("&gt;", gt..gt + 1);
            self.copy(gt + 1..kept.end);
        } else {
            self.copy(kept);
        }
    }

    /// Copy the stretch `kept` of `raw` one-for-one.
    fn copy(&mut self, kept: Range<usize>) {
        if !kept.is_empty() {
            let at = self.out.len();
            self.out.push_str(&self.raw[kept.clone()]);
            self.runs
                .push(OffsetRun::identity(at..self.out.len(), kept));
        }
    }

    /// Write `text` in place of the stretch `replaced` of `raw`, atomically
    /// onto all of it.
    fn write(&mut self, text: &str, replaced: Range<usize>) {
        let at = self.out.len();
        self.out.push_str(text);
        if !text.is_empty() && !replaced.is_empty() {
            self.runs
                .push(OffsetRun::entity(at..self.out.len(), replaced));
        }
    }
}

/// The declarations in `carried` that the element `e` does not make itself,
/// each written with a space before it, the innermost binding of each name
/// kept: what a child of an unwrapped frame must declare again.
pub(crate) fn redeclared(
    carried: &[(&str, &str)],
    raw: &str,
    e: &BytesStart<'_>,
) -> Result<String> {
    let mut missing = String::new();
    if carried.is_empty() {
        return Ok(missing);
    }
    let mut bound: HashSet<&str> = declarations(raw, e)?
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    let unbound: Vec<&str> = carried
        .iter()
        .rev()
        .filter(|(key, _)| bound.insert(key))
        .map(|(_, source)| *source)
        .collect();
    for source in unbound.into_iter().rev() {
        missing.push(' ');
        missing.push_str(source);
    }
    Ok(missing)
}

/// The namespace declarations of `e`, as (attribute name, source).
pub(crate) fn declarations<'a>(
    raw: &'a str,
    e: &BytesStart<'_>,
) -> Result<Vec<(&'a str, &'a str)>> {
    let mut declarations = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(malformed_xml)?;
        if attr.key.as_namespace_binding().is_some() {
            let extent = attribute_extent(raw, &attr)?;
            // From the name, past the whitespace before it.
            let source = raw[extent.whole].trim_start();
            let key = source.split('=').next().unwrap_or(source).trim_end();
            declarations.push((key, source));
        }
    }
    Ok(declarations)
}

/// The size of a part as its cuts are made, held within a limit: each cut
/// changes it by its text less its span, as no cut overlaps another.
#[derive(Debug)]
pub(crate) struct Growth {
    size: usize,
    /// How many cuts `size` counts.
    counted: usize,
    limit: u64,
}

impl Growth {
    /// The size of `raw`, held within `limit`.
    pub(crate) fn new(raw: &str, limit: u64) -> Self {
        Self {
            size: raw.len(),
            counted: 0,
            limit,
        }
    }

    /// Count each of `cuts` past those already counted.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] once the part outgrows its limit.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn count<S: AsRef<str>>(&mut self, cuts: &[Cut<S>]) -> Result<()> {
        for cut in &cuts[self.counted.min(cuts.len())..] {
            self.size = (self.size + cut.with.as_ref().len()).saturating_sub(cut.range.len());
        }
        self.counted = cuts.len();
        if self.size as u64 > self.limit {
            return Err(malformed_xml(
                "declaring namespaces again outgrows the part size limit",
            ));
        }
        Ok(())
    }
}

/// Check that each of `ranges`, in order of where they start, lies within `raw`
/// on character boundaries and clear of the one before it, for a splice into
/// the part `part`.
///
/// # Errors
///
/// [`ErrorKind::Processing`] naming the first range that does not.
///
/// [`ErrorKind::Processing`]: elide_core::ErrorKind::Processing
pub(crate) fn check_cuts(
    raw: &str,
    part: impl Display,
    ranges: impl IntoIterator<Item = Range<usize>>,
) -> Result<()> {
    let mut prev_end = 0;
    for Range { start, end } in ranges {
        if start > end || end > raw.len() {
            return Err(Error::processing(format!(
                "span {start}..{end} out of bounds in `{part}` (len {})",
                raw.len()
            )));
        }
        if !raw.is_char_boundary(start) || !raw.is_char_boundary(end) {
            return Err(Error::processing(format!(
                "span {start}..{end} falls mid-character in `{part}`"
            )));
        }
        if start < prev_end {
            return Err(Error::processing(format!(
                "span {start}..{end} overlaps an earlier one in `{part}`"
            )));
        }
        prev_end = end;
    }
    Ok(())
}

/// Where an attribute's name and value are written in a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttributeSource {
    /// Its name, prefix included.
    pub(crate) key: Range<usize>,
    /// Its value inside the quotes.
    pub(crate) value: Range<usize>,
}

/// Where a whole attribute and its value are written in a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttributeExtent {
    /// From the whitespace before its name to past its closing quote: what goes
    /// when the attribute is removed.
    pub(crate) whole: Range<usize>,
    /// Its value inside the quotes.
    pub(crate) value: Range<usize>,
}

/// Where the attribute `attr`, read from `raw`, is written in it.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if `attr` was not read straight out of `raw`.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(crate) fn attribute_source(raw: &str, attr: &XmlAttribute<'_>) -> Result<AttributeSource> {
    let outside = || malformed_xml("attribute outside the part");
    let key = raw
        .substr_range(attr.key.into_inner())
        .ok_or_else(outside)?;
    let Cow::Borrowed(value) = &attr.value else {
        return Err(malformed_xml("attribute without a source"));
    };
    let value = raw.substr_range(value).ok_or_else(outside)?;
    Ok(AttributeSource {
        key: Range::from(key),
        value: Range::from(value),
    })
}

/// Where the attribute `attr`, read from `raw`, is written in it, whole.
///
/// # Errors
///
/// As [`attribute_source`].
pub(crate) fn attribute_extent(raw: &str, attr: &XmlAttribute<'_>) -> Result<AttributeExtent> {
    /// The closing quote after a value, `"` or `'`: one byte, and always there,
    /// as quick-xml reads no unquoted value.
    const CLOSING_QUOTE: usize = 1;
    let AttributeSource { key, value } = attribute_source(raw, attr)?;
    let start = raw[..key.start]
        .trim_end_matches(|c: char| c.is_ascii_whitespace())
        .len();
    Ok(AttributeExtent {
        whole: start..value.end + CLOSING_QUOTE,
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opc::xml::ns::W;

    /// Remove `w:del`, unwrap `w:ins`, and drop `w:rsid*` attributes.
    struct Revisions;

    impl Rules for Revisions {
        fn content(&self) -> Option<ContentKind> {
            Some(ContentKind::Revision)
        }

        fn element(&self, name: Name<'_>, _attributes: &[Attribute<'_>]) -> Action {
            if name.is(W, "del") {
                Action::Remove
            } else if name.is(W, "ins") {
                Action::Unwrap
            } else {
                Action::Keep
            }
        }

        fn removes_attribute(&self, _element: Name<'_>, attribute: &Attribute<'_>) -> bool {
            attribute.name.in_namespace(W) && attribute.name.local.starts_with("rsid")
        }
    }

    #[test]
    fn removes_unwraps_and_strips_attributes_byte_faithfully() {
        let raw = r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" w:rsidR="00AB"><w:ins w:author="Jane"><w:r><w:t>kept</w:t></w:r></w:ins><w:del w:author="Jane"><w:r><w:delText>gone</w:delText></w:r></w:del><w:r w:rsidRPr="1"><w:t xml:space="preserve"> tail</w:t></w:r></w:p>"#;
        let edited = expect_edit(raw, &Revisions);
        // The paragraph's rsid, the insertion, the deletion, the run's rsid.
        assert_eq!(edited.count, 4);
        assert_eq!(
            edited.spliced.text,
            r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:r><w:t>kept</w:t></w:r><w:r><w:t xml:space="preserve"> tail</w:t></w:r></w:p>"#
        );
    }

    #[test]
    fn matches_by_namespace_not_prefix() {
        let raw = r#"<x:del xmlns:x="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><x:r/></x:del><del>kept</del>"#;
        assert_eq!(expect_edit(raw, &Revisions).spliced.text, "<del>kept</del>");
    }

    #[test]
    fn an_untouched_part_is_unchanged() {
        assert!(
            edit(r#"<w:p xmlns:w="urn:other"><w:del/></w:p>"#, &Revisions)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn check_refuses_a_document_type_and_runaway_nesting() {
        assert!(check(r#"<!DOCTYPE d [<!ENTITY x "Jane">]><d>&x;</d>"#).is_err());
        let deep = format!(
            "{}{}",
            "<a>".repeat(MAX_DEPTH + 1),
            "</a>".repeat(MAX_DEPTH + 1)
        );
        assert!(check(&deep).is_err());
        assert!(check("<a><b/></a>").is_ok());
    }

    #[test]
    fn spans_index_the_bytes_past_a_byte_order_mark() {
        let raw = "\u{feff}<a>x</a>";
        let mut reader = SpannedReader::new(raw);
        let mut spans = Vec::new();
        loop {
            let (event, span) = reader.read_event().unwrap();
            if matches!(event, Event::Eof) {
                break;
            }
            spans.push(&raw[span]);
        }
        assert_eq!(spans, ["<a>", "x", "</a>"]);
    }

    #[test]
    fn a_skipped_element_spans_its_subtree() {
        let raw = "<a><b><c/></b><d/></a>";
        let mut reader = SpannedReader::new(raw);
        let mut skipped: Option<Skipped> = None;
        loop {
            let (event, span) = reader.read_event().unwrap();
            if let Some(skip) = &mut skipped {
                if let Some(whole) = skip.read(&event, span.end).unwrap() {
                    assert_eq!(&raw[whole], "<b><c/></b>");
                    return;
                }
            } else if matches!(&event, Event::Start(e) if e.local_name().as_ref() == "b") {
                skipped = Some(Skipped::new(span.start));
            }
        }
    }

    #[test]
    fn a_skipped_element_left_open_is_refused() {
        let mut skipped = Skipped::new(0);
        assert!(skipped.read(&Event::Eof, 0).is_err());
    }

    #[test]
    fn splice_tolerates_nested_cuts_and_inserts_ahead() {
        assert_eq!(
            Spliced::new(
                "abcdef",
                vec![
                    Cut::remove(1..5),
                    Cut::remove(2..3),
                    Cut::new(1..1, "X"),
                    Cut::new(5..6, "Y"),
                ]
            )
            .text,
            "aXY"
        );
    }

    /// A cut that joins `]]` to a `>` leaves no `]]>` in text, whatever the
    /// cut was for.
    #[test]
    fn a_splice_escapes_the_close_a_cut_joins() {
        assert_eq!(
            Spliced::new("<t>a]]x>b</t>", vec![Cut::<&str>::remove(6..7)]).text,
            "<t>a]]&gt;b</t>"
        );
        assert_eq!(
            Spliced::new("<t>a]x]>b</t>", vec![Cut::new(5..6, "]")]).text,
            "<t>a]]]&gt;b</t>"
        );
    }

    /// A spliced text maps back onto what it kept, one-for-one, and what a cut
    /// wrote onto all it replaced; what a cut only removed maps onto nothing.
    #[test]
    fn a_splice_maps_back_onto_its_source() {
        let raw = r#"<w:p w:rsidR="00A1"><w:t>Call 555</w:t></w:p>"#;
        let attribute = raw.find(" w:rsidR").unwrap()..raw.find('>').unwrap();
        let Spliced { text, map } = Spliced::new(
            raw,
            vec![Cut::remove(attribute.clone()), Cut::new(0..4, "<w:x")],
        );
        assert_eq!(text, "<w:x><w:t>Call 555</w:t></w:p>");
        let number = text.find("555").unwrap();
        let given = raw.find("555").unwrap();
        assert_eq!(map.raw_ranges(number..number + 3), vec![given..given + 3]);
        assert_eq!(map.raw_ranges(1..2), vec![0..4]);
        assert_eq!(map.whole(attribute), None);
    }

    /// Where a join writes a `>` as a reference, the reference maps onto the
    /// `>` it was written for.
    #[test]
    fn a_joined_reference_maps_onto_its_character() {
        let raw = "<t>a]]<!--c-->>b</t>";
        let comment = raw.find("<!--").unwrap()..raw.find("-->").unwrap() + 3;
        let Spliced { text, map } = Spliced::new(raw, vec![Cut::<&str>::remove(comment.clone())]);
        assert_eq!(text, "<t>a]]&gt;b</t>");
        let reference = text.find("&gt;").unwrap();
        assert_eq!(
            map.raw_ranges(reference..reference + 4),
            vec![comment.end..comment.end + 1]
        );
        assert_eq!(
            map.raw_ranges(reference + 4..reference + 5),
            vec![comment.end + 1..comment.end + 2]
        );
    }

    #[test]
    fn a_checked_splice_refuses_overlaps_and_split_characters() {
        assert_eq!(
            Spliced::checked(
                "abcdef",
                "p",
                vec![Cut::new(4..5, "Y"), Cut::new(0..1, "X")]
            )
            .unwrap()
            .text,
            "XbcdYf"
        );
        let overlapping: Vec<Cut<&str>> = vec![Cut::remove(0..3), Cut::remove(2..4)];
        assert!(Spliced::checked("abcdef", "p", overlapping).is_err());
        assert!(Spliced::checked("é", "p", vec![Cut::<&str>::remove(1..2)]).is_err());
        assert!(Spliced::checked("ab", "p", vec![Cut::<&str>::remove(1..3)]).is_err());
    }
}
