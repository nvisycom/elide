//! [`EmlDocument`]: a decoded message, and the [`EmlLoader`] that reads one.
//!
//! It holds the header stream and the blobs of its bodies, written back
//! byte-faithfully.
//!
//! Every leaf body is a [`Blob`]: an HTML body is redacted by the HTML format,
//! a text body by the text format, an attachment by its own, and a forwarded
//! message by this one. A blob no format reads is removed by the engine, and
//! so from the message. Encode writes back only what changed: the stretch of
//! a header item a redaction changed, a body whose blob came back
//! changed (text in the charset the format that wrote it chose, under a
//! transfer encoding that keeps it readable), and a removed part with the delimiter line that opened it.
//! Everything else stays byte-identical.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::{iter, ptr, str};

use elide_codec::content::{ContentData, charset_param};
use elide_codec::extract::ExtractStream;
use elide_codec::{Blob, Decoded, DocumentLoader, EncodeContext, LocalId, Native, StreamMut};
use elide_core::content::EffectiveContentPolicy;
use elide_core::modality::text::Text;
use elide_core::{Error, Result};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

use super::FORMAT_ID;
use super::headers::{self, HeaderAddresser, HeaderSpan, Headers};
use crate::edit::{self, Edit, Traced};
use crate::encoding::{self, LineEnding, Octets};
use crate::header;
use crate::message::{Content, Leaf, LeafKind, Node, Outline, Transfer, bare_id, id_span};
use crate::sanitize::MailSanitizer;

/// The id of a message's header stream.
const HEADERS_ID: &str = "headers";

/// The extension each type of body is read as: a type here outranks the
/// extension of its filename.
const HINTS: [(&str, &str); 18] = [
    ("text/html", "html"),
    ("text/csv", "csv"),
    ("text/xml", "xml"),
    ("application/xml", "xml"),
    ("application/json", "json"),
    ("message/rfc822", "eml"),
    ("message/global", "eml"),
    ("application/mbox", "mbox"),
    ("application/pdf", "pdf"),
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/tiff", "tiff"),
    ("audio/wav", "wav"),
    ("audio/x-wav", "wav"),
    ("audio/mpeg", "mp3"),
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "docx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xlsx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "pptx",
    ),
];

/// A decoded message.
pub(super) struct EmlDocument {
    /// The message as sanitized, which encode writes the changes into.
    raw: Vec<u8>,
    /// The line break it is written with.
    le: LineEnding,
    /// The header fields read for detection.
    headers: Headers,
    /// Their items.
    stream: ExtractStream<HeaderSpan>,
    /// Every leaf body, in message order.
    bodies: Vec<Body>,
    /// Each multipart, by the index a body's place names.
    containers: Vec<Container>,
    /// Each `multipart/related`'s `start`, and the root it names.
    related: Vec<Related>,
    /// The sanitizer the decode applied, which the output must pass.
    sanitizer: MailSanitizer,
}

/// A leaf body, embedded as a blob.
struct Body {
    /// Its blob's id.
    id: LocalId,
    /// Its bytes as written.
    range: Range<usize>,
    /// What it is.
    kind: LeafKind,
    /// How it is transfer-encoded.
    transfer: Transfer,
    /// Its content as read, which its blob starts as: its decoded bytes,
    /// declared with its type and a text body's charset, which the format
    /// reading it reads the text in. A blob whose filename names no format is
    /// read as its type names.
    content: ContentData,
    /// Its `Content-Type` field, by index in the headers, if it has one.
    content_type_field: Option<usize>,
    /// Where its `Content-Transfer-Encoding` field names the encoding, if it
    /// has the field: the token, which a change of encoding rewrites alone,
    /// so the field's comments stay as they are, or where a field naming
    /// none would take one.
    transfer_field: Option<Range<usize>>,
    /// What it is declared to hold when written as it is.
    declared: Octets,
    /// Whether it is a `message/global`, which may take any transfer
    /// encoding, where a `message/rfc822` takes only an identity one.
    global: bool,
    /// Where a field is added to its part.
    fields_end: usize,
    /// Whether it is the root's body and the message declares no
    /// `MIME-Version`, which a reader needs before it reads a transfer
    /// encoding or a charset added to it.
    unversioned: bool,
    /// Where it sits: the root, or a multipart's child.
    place: Place,
}

/// Where a [`Body`] sits.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// It is the message's only body.
    Root,
    /// It is the child `index` of the multipart `container`.
    Child { container: usize, index: usize },
}

/// The parameters of a `multipart/related` that name its root: its `start`,
/// by the root's `Content-ID`, and its `type`, by the root's media type.
/// Each is written again as the encode leaves the root.
#[derive(Debug, Clone)]
struct Related {
    /// Its `start`, if that names one of its parts.
    start: Option<Start>,
    /// The `type` parameter's value, if it has one.
    root_type: Option<Range<usize>>,
    /// Each part, by the bytes its removal reaches, and its media type.
    parts: Vec<(Range<usize>, String)>,
    /// Which of the parts is the root.
    root: usize,
}

/// A `multipart/related`'s `start`, which names its root part by the root's
/// `Content-ID`: a redaction of that identifier is written into it too, so it
/// names the same part and no longer holds what was redacted.
#[derive(Debug, Clone)]
struct Start {
    /// The `start` parameter, in however many sections.
    param: header::Param,
    /// The root's `Content-ID` value.
    root_id: Range<usize>,
    /// The `Content-ID` values of the root's siblings.
    others: Vec<Range<usize>>,
}

impl Related {
    /// The edits keeping the `start` and the `type` naming the root, its
    /// `Content-ID` as the header `edits` write it, the parts `removals`
    /// take out gone.
    ///
    /// A root removed takes the `start` with it, so the first part kept is
    /// the root (RFC 2387), and the `type` names that part's, where it names
    /// another: with none kept, that of the empty part left in their place,
    /// which is plain text.
    fn edits(&self, raw: &[u8], edits: &[Edit], removals: &[Edit]) -> Result<Vec<Edit>> {
        let gone = |range: &Range<usize>| {
            removals
                .iter()
                .any(|removal| edit::covers(&removal.range, range))
        };
        if !gone(&self.parts[self.root].0) {
            return match &self.start {
                Some(start) => start.edits(raw, edits, gone),
                None => Ok(Vec::new()),
            };
        }
        let mime_type = self
            .parts
            .iter()
            .find(|(part, _)| !gone(part))
            .map_or("text/plain", |(_, mime_type)| mime_type.as_str());
        let retyped = self
            .root_type
            .as_ref()
            .filter(|range| {
                let value = String::from_utf8_lossy(&raw[(*range).clone()]);
                !value
                    .trim()
                    .trim_matches('"')
                    .eq_ignore_ascii_case(mime_type)
            })
            .map(|range| Edit::new(range.clone(), format!("\"{mime_type}\"")));
        Ok(self
            .start
            .iter()
            .flat_map(|start| start.param.removed())
            .chain(retyped)
            .collect())
    }
}

impl Start {
    /// The edits keeping the `start` naming its root, its `Content-ID` as
    /// the header `edits` write it, the parts `gone` says are taken out left
    /// out.
    ///
    /// A root whose identifier is written as one a sibling's reads (two
    /// redacted to the same stand-in) is told apart by a suffix, written in
    /// its `Content-ID` too, over the edits within it.
    fn edits(
        &self,
        raw: &[u8],
        edits: &[Edit],
        gone: impl Fn(&Range<usize>) -> bool,
    ) -> Result<Vec<Edit>> {
        let read = |id: &Range<usize>| String::from_utf8_lossy(&raw[id.clone()]).into_owned();
        let written = |id: &Range<usize>| -> Result<Option<String>> {
            let mut within = edits
                .iter()
                .filter(|edit| edit::covers(id, &edit.range))
                .peekable();
            if within.peek().is_none() {
                return Ok(None);
            }
            let bytes = edit::apply_within(raw, id.clone(), within.cloned())?.bytes;
            Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
        };
        let rewritten = written(&self.root_id)?;
        let edited = rewritten.is_some();
        let mut root = rewritten.unwrap_or_else(|| read(&self.root_id));
        let span = id_span(&root);
        let id = root[span.clone()].to_owned();
        let mut taken = HashSet::new();
        for other in self.others.iter().filter(|other| !gone(other)) {
            taken.insert(bare_id(&written(other)?.unwrap_or_else(|| read(other))));
        }
        let mut out = Vec::new();
        let named = if taken.contains(&id) {
            let unique = (2..)
                .map(|n| suffixed(&id, n))
                .find(|unique| !taken.contains(unique))
                .unwrap_or_default();
            // Over the identifier itself, not a comment that holds its text.
            root.replace_range(span, &unique);
            out.push(Edit::new(self.root_id.clone(), root));
            unique
        } else if edited {
            id
        } else {
            return Ok(out);
        };
        let named = encoding::backslashed(&named, encoding::QUOTED_SPECIALS);
        out.extend(self.param.rewritten("start", format!("\"<{named}>\"")));
        Ok(out)
    }
}

/// The identifier `id` told apart by `n`: before its `@`, or after it all.
fn suffixed(id: &str, n: usize) -> String {
    match id.rsplit_once('@') {
        Some((local, domain)) => format!("{local}.{n}@{domain}"),
        None => format!("{id}.{n}"),
    }
}

/// A multipart: its children, by the bytes each one's removal reaches (from
/// its header block to its body's end), its boundary, and where it sits.
#[derive(Debug, Clone)]
struct Container {
    /// Its children, by the bytes each one's removal reaches.
    children: Vec<Range<usize>>,
    /// The boundary its delimiter lines are written with.
    boundary: Option<String>,
    /// Where it sits: in the multipart around it, or the message's root.
    place: Place,
}

impl EmlDocument {
    /// The document of the sanitized message `raw`, its header items
    /// addressing the message given through where `raw` came from.
    fn read(raw: Traced, sanitizer: MailSanitizer) -> Result<(Self, Vec<Blob>)> {
        let (raw, source) = raw.into_parts();
        let outline = Outline::read(&raw)?;
        let (headers, items) = Headers::read(&raw, &outline);
        let mut layout = Layout::new(&raw, &headers);
        layout.collect(&outline.root, Place::Root);
        let blobs = layout.blobs;
        // The layout borrows the message and its headers, taken last.
        let doc = Self {
            le: outline.le,
            stream: ExtractStream::new(FORMAT_ID, items, HeaderAddresser::new(source)),
            bodies: layout.bodies,
            containers: layout.containers,
            related: layout.related,
            sanitizer,
            headers,
            raw,
        };
        Ok((doc, blobs))
    }

    /// Whether `blob`, the new content of the forwarded message `body`, to
    /// be written under `transfer`, holds a line that delimits a multipart
    /// around it, so would end the part early. RFC 2046 lets a
    /// `message/rfc822` take no transfer encoding that would hide it; one
    /// sent under one all the same is written under it, which does, as is a
    /// `message/global` that outgrew `8bit`.
    fn ends_its_part(&self, body: &Body, transfer: Transfer, blob: &Blob) -> bool {
        // Base64 has no lines, and quoted-printable escapes a line's
        // opening `--`: only a message written as it is can end its part.
        if body.kind != LeafKind::Message || transfer != Transfer::Identity {
            return false;
        }
        let mut place = body.place;
        let around = iter::from_fn(|| {
            let Place::Child { container, .. } = place else {
                return None;
            };
            let container = &self.containers[container];
            place = container.place;
            Some(container.boundary.as_deref())
        })
        .flatten();
        encoding::opens_delimiter(blob.content.as_bytes(), around)
    }

    /// The edits keeping each `multipart/related`'s `start` and `type`
    /// naming its root, as `edits`, those of the header items, write its
    /// `Content-ID`, and the parts `removals` take out leave it
    /// ([`Related::edits`]).
    fn related_edits(&self, edits: &[Edit], removals: &[Edit]) -> Result<Vec<Edit>> {
        let mut out = Vec::new();
        for related in &self.related {
            out.extend(related.edits(&self.raw, edits, removals)?);
        }
        Ok(out)
    }

    /// The edits writing each body's new content, as `blobs` hold it, into
    /// the message, but those of the bodies `removed`: those to the fields
    /// that declare it, then those to the bodies themselves.
    fn body_edits(
        &self,
        blobs: &[Blob],
        removed: &HashSet<usize>,
    ) -> Result<(Vec<Edit>, Vec<Edit>)> {
        let by_id: HashMap<&LocalId, &Blob> = blobs.iter().map(|blob| (&blob.id, blob)).collect();
        let (mut fields, mut contents) = (Vec::new(), Vec::new());
        for (i, body) in self.bodies.iter().enumerate() {
            if removed.contains(&i) {
                continue;
            }
            if let Some(blob) = by_id.get(&body.id) {
                let (before, within): (Vec<_>, Vec<_>) = body
                    .edits(self, blob)?
                    .into_iter()
                    .partition(|edit| edit.range.start < body.range.start);
                fields.extend(before);
                contents.extend(within);
            }
        }
        Ok((fields, contents))
    }

    /// The edits that remove the bodies `removed` with the parts that hold
    /// them, each multipart keeping one child.
    fn removals(&self, removed: &HashSet<usize>) -> Vec<Edit> {
        let mut edits = Vec::new();
        let mut by_container: HashMap<usize, Vec<usize>> = HashMap::new();
        for &body in removed {
            match self.bodies[body].place {
                Place::Root => edits.push(Edit::remove(self.bodies[body].range.clone())),
                Place::Child { container, index } => {
                    by_container.entry(container).or_default().push(index);
                }
            }
        }
        for (container, mut gone) in by_container {
            gone.sort_unstable();
            edits.extend(remove_children(&self.containers[container].children, &gone));
        }
        edits
    }
}

/// A message's bodies and the multiparts holding them, as read.
struct Layout<'m> {
    /// The message.
    raw: &'m [u8],
    /// Its fields read for detection, a body's `Content-Type` among them.
    headers: &'m Headers,
    /// The index of each of `headers` by its line(s), to find many by.
    fields: HashMap<Range<usize>, usize>,
    bodies: Vec<Body>,
    /// Each body's blob, in the same order.
    blobs: Vec<Blob>,
    containers: Vec<Container>,
    related: Vec<Related>,
}

impl<'m> Layout<'m> {
    /// The layout of the message `raw`, read for detection as `headers`, its
    /// bodies yet to be collected.
    fn new(raw: &'m [u8], headers: &'m Headers) -> Self {
        Self {
            raw,
            headers,
            fields: headers.positions(),
            bodies: Vec::new(),
            blobs: Vec::new(),
            containers: Vec::new(),
            related: Vec::new(),
        }
    }

    /// What names the root of `node`, if it is a `multipart/related` with a
    /// `start` naming one of its parts or a `type`.
    fn related(&self, node: &Node) -> Option<Related> {
        let children = node.children();
        if node.mime_type != "multipart/related" || children.is_empty() {
            return None;
        }
        let index = self.fields.get(&node.field("content-type")?.range)?;
        let params = &self.headers.at(*index).params;
        let named = node.named_root();
        let start = named.zip(params.start.as_ref()).and_then(|(root, start)| {
            Some(Start {
                param: start.clone(),
                root_id: root.field("content-id")?.value.clone(),
                others: children
                    .iter()
                    .filter(|child| !ptr::eq(*child, root))
                    .filter_map(|child| Some(child.field("content-id")?.value.clone()))
                    .collect(),
            })
        });
        if start.is_none() && params.root_type.is_none() {
            return None;
        }
        Some(Related {
            start,
            root_type: params.root_type.clone(),
            parts: children
                .iter()
                .map(|child| (child.header.start..child.body.end, child.mime_type.clone()))
                .collect(),
            root: named
                .and_then(|root| children.iter().position(|child| ptr::eq(child, root)))
                .unwrap_or(0),
        })
    }

    /// Record the bodies under `node`, which sits at `place`.
    fn collect(&mut self, node: &Node, place: Place) {
        let Content::Leaf(leaf) = &node.content else {
            self.related.extend(self.related(node));
            let container = self.containers.len();
            let children = node.children();
            self.containers.push(Container {
                children: children
                    .iter()
                    .map(|child| child.header.start..child.body.end)
                    .collect(),
                boundary: node.params.boundary.clone(),
                place,
            });
            for (index, child) in children.iter().enumerate() {
                self.collect(child, Place::Child { container, index });
            }
            return;
        };
        let field = |name: &str| node.field(name);
        let hint = hint(&node.mime_type, leaf).unwrap_or_default();
        let id = if hint.is_empty() {
            format!("part-{}", node.section)
        } else {
            format!("part-{}.{hint}", node.section)
        };
        let content_type = match &node.params.charset {
            Some(charset) => format!("{}; charset={charset}", node.mime_type),
            None => node.mime_type.clone(),
        };
        let mut content = ContentData::new(leaf.decoded.clone()).with_content_type(content_type);
        if let Some(filename) = &leaf.filename {
            content = content.with_filename(filename.clone());
        }
        let id = LocalId::new(id);
        self.blobs
            .push(Blob::new(id.clone(), content.clone(), hint));
        self.bodies.push(Body {
            id,
            range: node.body.clone(),
            kind: leaf.kind,
            transfer: leaf.transfer,
            content,
            content_type_field: field("content-type")
                .and_then(|ct| self.fields.get(&ct.range).copied()),
            transfer_field: field("content-transfer-encoding")
                .map(|f| header::mechanism(self.raw, f.value.clone())),
            declared: leaf.declared,
            global: node.mime_type == "message/global",
            fields_end: node.blank_line(self.raw),
            unversioned: matches!(place, Place::Root) && field("mime-version").is_none(),
            place,
        });
    }
}

/// `edits` without those inside one of `removals`, which takes their bytes
/// out with it.
///
/// A field added where a removal ends belongs to the part kept after it,
/// which starts there when it has no header fields of its own; a body written
/// where one starts, the part kept before it, whose empty body ends there.
fn retain_outside(edits: &mut Vec<Edit>, removals: &[Edit]) {
    edits.retain(|edit| {
        !removals.iter().any(|gone| {
            let at_start = edit.range.is_empty() && edit.range.start == gone.range.start;
            gone.range.contains(&edit.range.start) && edit.range.end <= gone.range.end && !at_start
        })
    });
}

/// The edits that remove the children `gone` (sorted) of a multipart whose
/// children are `children`, each with the delimiter line that opened it.
///
/// A part runs up to the line break before the next delimiter, so a later
/// child goes from the end of the one before it, and a leading run up to the
/// start of the first child kept. When none is kept the first is emptied
/// instead: a multipart must keep one.
fn remove_children(children: &[Range<usize>], gone: &[usize]) -> Vec<Edit> {
    let kept = (0..children.len()).find(|i| !gone.contains(i));
    let mut edits = Vec::new();
    let leading = match kept {
        Some(first) if first > 0 => {
            edits.push(Edit::remove(children[0].start..children[first].start));
            first
        }
        Some(_) => 0,
        None => {
            edits.push(Edit::remove(children[0].start..children[0].end));
            1
        }
    };
    for &index in gone.iter().filter(|&&index| index >= leading.max(1)) {
        edits.push(Edit::remove(children[index - 1].end..children[index].end));
    }
    edits
}

/// The types that say only that a part is bytes, leaving its filename to
/// say what they are.
const GENERIC: [&str; 4] = [
    "application/octet-stream",
    "binary/octet-stream",
    "application/unknown",
    "application/x-download",
];

/// The extensions a text part's filename may name: the formats that read
/// text. Any other is read as plain text.
const TEXT_EXTENSIONS: [&str; 6] = ["txt", "csv", "json", "xml", "html", "htm"];

/// The extension the body `leaf`, of type `mime_type`, is read as: HTML and
/// messages by their kind, then the format its type names, then its filename
/// (for a text part, only one naming a text format), then plain text for a
/// text part.
///
/// A type naming a format outranks a filename's extension, which would
/// otherwise route a `report.txt` sent as `application/pdf` past the PDF
/// format; plain text names none, so a `data.csv` sent as `text/plain` is
/// read as CSV, and a generic type (`application/octet-stream`) leaves the
/// filename to say. Any other type of a binary part, one a format may be
/// registered for though none here is known to, gives no hint: the registry
/// resolves it by its type, then by the filename its blob carries.
fn hint(mime_type: &str, leaf: &Leaf) -> Option<String> {
    let kind = leaf.kind;
    match kind {
        LeafKind::Html => return Some("html".to_owned()),
        LeafKind::Message => return Some("eml".to_owned()),
        LeafKind::Text | LeafKind::Binary => {}
    }
    let from_type = HINTS
        .iter()
        .find(|(mime, _)| *mime == mime_type)
        .map(|(_, ext)| (*ext).to_owned());
    if from_type.is_none() && kind == LeafKind::Binary && !GENERIC.contains(&mime_type) {
        return None;
    }
    let from_name = || {
        leaf.filename
            .as_deref()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .filter(|ext| !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()))
            .filter(|ext| kind == LeafKind::Binary || TEXT_EXTENSIONS.contains(&ext.as_str()))
    };
    from_type
        .or_else(from_name)
        .or_else(|| (kind == LeafKind::Text).then(|| "txt".to_owned()))
}

impl Body {
    /// The charset `blob`, this body's new content, must declare instead of
    /// the body's own, when the format that wrote its text moved it to
    /// another: for a text body, or any other that declared one.
    fn redeclared(&self, blob: &Blob) -> Option<String> {
        let charset = declared_charset(&blob.content)?;
        let own = declared_charset(&self.content);
        let same = own
            .as_deref()
            .is_some_and(|own| own.eq_ignore_ascii_case(&charset));
        ((self.kind.is_text() || own.is_some()) && !same).then(|| charset.into_owned())
    }

    /// `blob`, this body's new content, as written into the message: the
    /// encoded body and its transfer encoding.
    ///
    /// A body keeps its transfer encoding unless its new bytes cannot be sent
    /// under it: then text is written in quoted-printable, and anything else,
    /// or text in a charset whose bytes are not lines (UTF-16, UTF-32, by its
    /// label or its byte-order mark), in base64. Only text has its line
    /// breaks written as the message's, so anything else stays as written
    /// only while its line breaks already are; in quoted-printable it keeps
    /// its every byte. No line of a body written as it is or in
    /// quoted-printable opens with `--`, which could read as a multipart
    /// delimiter.
    fn rewritten(&self, blob: &Blob, le: LineEnding) -> (Vec<u8>, Transfer) {
        let bytes = blob.content.as_bytes();
        // No decoder reads UTF-32, so none knows its big-endian mark.
        let wide = declared_charset(&blob.content).is_some_and(|charset| is_wide(&charset))
            || Encoding::for_bom(bytes).is_some_and(|(encoding, _)| encoding != UTF_8)
            || bytes.starts_with(&UTF_32BE_BOM);
        let text = self.kind.is_text() && !wide;
        let transfer = match (self.kind, self.transfer) {
            (LeafKind::Message, Transfer::Identity)
                if self.global && Octets::of(bytes) == Octets::Binary =>
            {
                Transfer::Base64
            }
            (LeafKind::Message, transfer)
            | (_, transfer @ (Transfer::Base64 | Transfer::QuotedPrintable)) => transfer,
            // Written as it is, its every byte stays: so too its line breaks,
            // which must already be the message's.
            (LeafKind::Binary, Transfer::Identity)
                if encoding::is_seven_bit(bytes)
                    && !encoding::opens_dashes(bytes)
                    && encoding::with_line_ending(bytes, le) == bytes =>
            {
                Transfer::Identity
            }
            _ if !text => Transfer::Base64,
            (_, Transfer::Identity)
                if encoding::is_seven_bit(bytes) && !encoding::opens_dashes(bytes) =>
            {
                Transfer::Identity
            }
            _ => Transfer::QuotedPrintable,
        };
        let encoded = match transfer {
            Transfer::Base64 => {
                // Its last line break is the one closing the body.
                let mut out = encoding::base64(bytes, le);
                out.truncate(out.len().saturating_sub(le.as_str().len()));
                out
            }
            Transfer::QuotedPrintable if text => encoding::quoted_printable(bytes, le),
            Transfer::QuotedPrintable => encoding::quoted_printable_exact(bytes, le),
            Transfer::Identity if text => encoding::with_line_ending(bytes, le),
            Transfer::Identity => bytes.to_vec(),
        };
        (encoded, transfer)
    }

    /// The edits writing `blob`, this body's new content, into the message,
    /// with the fields that declare how it is now written; none when it is
    /// as read.
    ///
    /// # Errors
    ///
    /// [`Redaction`](elide_core::ErrorKind::Redaction) if it is a forwarded
    /// message whose new content would end the part it is in.
    fn edits(&self, doc: &EmlDocument, blob: &Blob) -> Result<Vec<Edit>> {
        let le = doc.le;
        let mut edits = Vec::new();
        let charset = self.redeclared(blob);
        // A forward written as it is keeps that, but is declared anew once
        // its bytes no longer fit what it was declared to hold: `8bit`, or
        // `binary` past that (a `message/global` past `8bit` is in base64).
        let mut outgrown = None;
        let transfer = if blob.content.as_bytes() == self.content.as_bytes() {
            // Text moved to another charset may keep its bytes.
            if charset.is_none() {
                return Ok(edits);
            }
            self.transfer
        } else {
            let (bytes, transfer) = self.rewritten(blob, le);
            if doc.ends_its_part(self, transfer, blob) {
                return Err(Error::redaction(
                    "a forwarded message's redaction would write a line that ends the part it is \
                     in",
                ));
            }
            if transfer == Transfer::Identity {
                let holds = Octets::of(&bytes);
                outgrown = (holds > self.declared).then_some(holds);
            }
            edits.push(Edit::new(self.range.clone(), bytes));
            transfer
        };
        let redeclared = transfer != self.transfer || outgrown.is_some();
        if self.unversioned && (charset.is_some() || redeclared) {
            edits.push(Edit::insert(
                self.fields_end,
                field_line("MIME-Version", "1.0", le),
            ));
        }
        if let Some(charset) = charset {
            edits.push(match self.content_type_field {
                Some(index) => doc.headers.with_charset(index, &charset),
                None => Edit::insert(
                    self.fields_end,
                    field_line(
                        "Content-Type",
                        &format!("text/plain; charset={}", headers::charset_value(&charset)),
                        le,
                    ),
                ),
            });
        }
        if redeclared {
            let value = outgrown.map_or_else(|| transfer.as_str(), Octets::as_str);
            edits.push(match &self.transfer_field {
                // One named none: the token goes before its comments.
                Some(at) if at.is_empty() && doc.raw.get(at.start) == Some(&b'(') => {
                    Edit::insert(at.start, format!("{value} "))
                }
                Some(token) => Edit::new(token.clone(), value),
                None => Edit::insert(
                    self.fields_end,
                    field_line("Content-Transfer-Encoding", value, le),
                ),
            });
        }
        Ok(edits)
    }
}

/// The charset `content` is declared in, if any.
fn declared_charset(content: &ContentData) -> Option<Cow<'_, str>> {
    content.content_type().and_then(charset_param)
}

/// The header field `name: value`, a line of its own.
fn field_line(name: &str, value: &str, le: LineEnding) -> String {
    format!("{name}: {value}{}", le.as_str())
}

/// The byte-order mark of UTF-32BE. UTF-32LE's starts with UTF-16LE's, which
/// a decoder knows.
const UTF_32BE_BOM: [u8; 4] = [0, 0, 0xFE, 0xFF];

/// Whether `charset` encodes text in units wider than a byte, so its bytes
/// are not lines a transfer encoding may break or rewrite: UTF-16 by any of
/// its labels, and the UTF-32 no decoder reads by name.
fn is_wide(charset: &str) -> bool {
    let charset = charset.trim();
    match Encoding::for_label(charset.as_bytes()) {
        Some(encoding) => encoding == UTF_16LE || encoding == UTF_16BE,
        None => {
            let charset = charset.to_ascii_lowercase();
            charset.starts_with("utf-32") || charset.starts_with("ucs-4")
        }
    }
}

impl Native for EmlDocument {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        vec![(
            LocalId::new(HEADERS_ID),
            StreamMut::new::<Text, _>(&mut self.stream),
        )]
    }

    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData> {
        let removed_bodies: HashSet<usize> = (0..self.bodies.len())
            .filter(|&i| context.removed.contains(&self.bodies[i].id))
            .collect();
        let mut fields = headers::edits(&self.raw, self.stream.items(), self.le)?;
        let removals = self.removals(&removed_bodies);
        let roots = self.related_edits(&fields, &removals)?;
        // A root's `Content-ID` written again takes the place of its edits.
        fields.retain(|edit| {
            !roots
                .iter()
                .any(|root| edit::covers(&root.range, &edit.range))
        });
        fields.extend(roots);
        let (declared, mut edits) = self.body_edits(context.blobs, &removed_bodies)?;
        fields.extend(declared);
        retain_outside(&mut fields, &removals);
        retain_outside(&mut edits, &removals);
        // Every edit to a header line, folded together where a line they
        // share outgrows a header line.
        edits.extend(headers::folded(&self.raw, fields, self.le)?);
        edits.extend(removals);
        let out = edit::apply(&self.raw, edits)?;
        Ok(ContentData::new(out.into()))
    }

    fn validate(&self, output: &ContentData) -> Result<()> {
        self.sanitizer.check(output.as_bytes())
    }
}

/// Loader for single messages. Produces one document per message, its bodies
/// and attachments as blobs.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct EmlLoader;

impl DocumentLoader for EmlLoader {
    /// Decode `content` as a message: sanitized under `policy`
    /// ([`MailSanitizer`]), then read into its header stream and its bodies.
    async fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> Result<Decoded> {
        let sanitizer = MailSanitizer::new(policy);
        let (raw, stripped) = sanitizer.sanitize(content.as_bytes())?;
        let (native, blobs) = EmlDocument::read(raw, sanitizer)?;
        Ok(Decoded::new(native, blobs).with_stripped(stripped))
    }
}

#[cfg(test)]
mod tests;
