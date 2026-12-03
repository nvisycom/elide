//! [`EmlDocument`]: a decoded message, its header stream and the blobs of its
//! bodies, written back byte-faithfully; and the [`EmlLoader`] that reads one.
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
use std::{iter, str};

use bytes::Bytes;
use elide_codec::content::{ContentData, charset_param};
use elide_codec::extract::ExtractStream;
use elide_codec::{Blob, Document, DocumentLoader, EncodeContext, LocalId, Native, StreamMut};
use elide_core::modality::text::Text;
use elide_core::redaction::HiddenContentPolicy;
use elide_core::{Error, Result};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

use super::FORMAT_ID;
use super::headers::{self, HeaderAddresser, HeaderSpan, Headers};
use crate::edit::{self, Edit, Traced};
use crate::encoding::{self, LineEnding};
use crate::message::{Content, LeafKind, Node, Outline, Transfer, message_id};
use crate::sanitize::MailSanitizer;

/// The id of a message's header stream.
const HEADERS_ID: &str = "headers";

/// The extension each type of body is read as, when its filename has none.
const HINTS: [(&str, &str); 18] = [
    ("text/plain", "txt"),
    ("text/html", "html"),
    ("text/csv", "csv"),
    ("text/xml", "xml"),
    ("application/xml", "xml"),
    ("application/json", "json"),
    ("message/rfc822", "eml"),
    ("message/global", "eml"),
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
pub(crate) struct EmlDocument {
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
    starts: Vec<Start>,
    /// The sanitizer the decode applied, which the output must pass.
    sanitizer: MailSanitizer,
}

/// A leaf body, embedded as a blob.
struct Body {
    /// Its blob's id.
    id: LocalId,
    /// The extension its blob is read as; empty when none fits.
    hint: String,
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
    content_type: Option<usize>,
    /// Its `Content-Transfer-Encoding` field's line(s), if it has one.
    transfer_field: Option<Range<usize>>,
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

/// A `multipart/related`'s `start`, which names its root part by the root's
/// `Content-ID`: a redaction of that identifier is written into it too, so it
/// names the same part and no longer holds what was redacted.
#[derive(Debug, Clone)]
struct Start {
    /// The `start` parameter's value.
    value: Range<usize>,
    /// The root's `Content-ID` value.
    id: Range<usize>,
}

impl Start {
    /// The edit writing into `start` the identifier `edits` write its root's
    /// `Content-ID` as; `None` when they leave it as read.
    fn rewritten(&self, raw: &[u8], edits: &[Edit]) -> Result<Option<Edit>> {
        let within: Vec<Edit> = edits
            .iter()
            .filter(|edit| self.id.start <= edit.range.start && edit.range.end <= self.id.end)
            .cloned()
            .collect();
        if within.is_empty() {
            return Ok(None);
        }
        let id = edit::apply_within(raw, self.id.clone(), within)?.bytes;
        let id = message_id(&String::from_utf8_lossy(&id));
        let id = encoding::backslashed(&id, encoding::QUOTED_SPECIALS);
        Ok(Some(Edit::new(self.value.clone(), format!("\"<{id}>\""))))
    }
}

/// A multipart: its children, its boundary, and where it sits.
#[derive(Debug, Clone)]
struct Container {
    /// Its children.
    children: Vec<Child>,
    /// The boundary its delimiter lines are written with.
    boundary: Option<String>,
    /// Where it sits: in the multipart around it, or the message's root.
    place: Place,
}

/// A multipart's child, by the bytes its removal reaches.
#[derive(Debug, Clone)]
struct Child {
    /// Where its header block starts.
    start: usize,
    /// Where its body ends.
    end: usize,
}

impl EmlDocument {
    /// The document of the sanitized message `raw`, its header items
    /// addressing the message given through where `raw` came from.
    fn read(raw: Traced, sanitizer: MailSanitizer) -> Result<(Self, Vec<Blob>)> {
        let addresser = HeaderAddresser::new(raw.source_map());
        let raw = raw.bytes;
        let outline = Outline::read(&raw)?;
        let (headers, items) = Headers::read(&raw, &outline);
        let mut layout = Layout::new(&raw, &headers);
        layout.collect(&outline.root, Place::Root);
        let Layout {
            bodies,
            containers,
            starts,
            ..
        } = layout;
        let blobs = bodies
            .iter()
            .map(|body| Blob::new(body.id.clone(), body.content.clone(), body.hint.clone()))
            .collect();
        let doc = Self {
            raw,
            le: outline.le,
            headers,
            stream: ExtractStream::new(FORMAT_ID, items, addresser),
            bodies,
            containers,
            starts,
            sanitizer,
        };
        Ok((doc, blobs))
    }

    /// Whether `blob`, the new content of the forwarded message `body` written
    /// as it is, holds a line that delimits a multipart around it, so would
    /// end the part early. RFC 2046 lets a message take no transfer encoding
    /// that would hide it.
    fn ends_its_part(&self, body: &Body, blob: &Blob) -> bool {
        if body.kind != LeafKind::Message || body.transfer == Transfer::Base64 {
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
    bodies: Vec<Body>,
    containers: Vec<Container>,
    starts: Vec<Start>,
}

impl<'m> Layout<'m> {
    /// The layout of the message `raw`, read for detection as `headers`, its
    /// bodies yet to be collected.
    fn new(raw: &'m [u8], headers: &'m Headers) -> Self {
        Self {
            raw,
            headers,
            bodies: Vec::new(),
            containers: Vec::new(),
            starts: Vec::new(),
        }
    }

    /// The `start` of `node`, if it is a `multipart/related` naming its root
    /// by one.
    fn start(&self, node: &Node) -> Option<Start> {
        node.params.start.as_ref()?;
        let root = node.related_root()?;
        let content_type = node.field("content-type")?;
        let value = self
            .headers
            .fields
            .iter()
            .find(|field| field.range == content_type.range)?
            .params
            .start
            .as_ref()?
            .value
            .clone();
        Some(Start {
            value,
            id: root.field("content-id")?.value.clone(),
        })
    }

    /// Record the bodies under `node`, which sits at `place`.
    fn collect(&mut self, node: &Node, place: Place) {
        match &node.content {
            Content::Multipart(children) => {
                self.starts.extend(self.start(node));
                let container = self.containers.len();
                self.containers.push(Container {
                    children: children
                        .iter()
                        .map(|child| Child {
                            start: child.header.start,
                            end: child.body.end,
                        })
                        .collect(),
                    boundary: node.params.boundary.clone(),
                    place,
                });
                for (index, child) in children.iter().enumerate() {
                    self.collect(child, Place::Child { container, index });
                }
            }
            Content::Leaf(leaf) => {
                let field = |name: &str| node.field(name);
                let content_type = field("content-type").and_then(|ct| {
                    self.headers
                        .fields
                        .iter()
                        .position(|field| field.range == ct.range)
                });
                let hint = hint(node, leaf.kind, leaf.filename.as_deref()).unwrap_or_default();
                let id = if hint.is_empty() {
                    format!("part-{}", node.section)
                } else {
                    format!("part-{}.{hint}", node.section)
                };
                self.bodies.push(Body {
                    id: LocalId::new(id),
                    hint,
                    range: node.body.clone(),
                    kind: leaf.kind,
                    transfer: leaf.transfer,
                    content: ContentData::new(Bytes::from(leaf.decoded.clone())).with_content_type(
                        match &leaf.charset {
                            Some(charset) => format!("{}; charset={charset}", node.mime_type),
                            None => node.mime_type.clone(),
                        },
                    ),
                    content_type,
                    transfer_field: field("content-transfer-encoding").map(|f| f.range.clone()),
                    fields_end: node.blank_line(self.raw),
                    unversioned: matches!(place, Place::Root) && field("mime-version").is_none(),
                    place,
                });
            }
        }
    }
}

/// The edits that remove the children `gone` (sorted) of a multipart whose
/// children are `children`, each with the delimiter line that opened it.
///
/// A part runs up to the line break before the next delimiter, so a later
/// child goes from the end of the one before it, and a leading run up to the
/// start of the first child kept. When none is kept the first is emptied
/// instead: a multipart must keep one.
fn remove_children(children: &[Child], gone: &[usize]) -> Vec<Edit> {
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

/// The extensions a text part's filename may name: the formats that read
/// text. Any other is read as plain text.
const TEXT_EXTENSIONS: [&str; 6] = ["txt", "csv", "json", "xml", "html", "htm"];

/// The extension `node`'s body is read as: HTML and messages by their kind,
/// then the format its type names, then its filename (for a text part, only
/// one naming a text format), then plain text for a text part.
///
/// A type naming a format outranks a filename's extension, which would
/// otherwise route a `report.txt` sent as `application/pdf` past the PDF
/// format; plain text names none, so a `data.csv` sent as `text/plain` is
/// read as CSV, and a generic type (`application/octet-stream`) leaves the
/// filename to say.
fn hint(node: &Node, kind: LeafKind, filename: Option<&str>) -> Option<String> {
    match kind {
        LeafKind::Html => return Some("html".to_owned()),
        LeafKind::Message => return Some("eml".to_owned()),
        LeafKind::Text | LeafKind::Binary => {}
    }
    let from_type = HINTS
        .iter()
        .find(|(mime, _)| *mime == node.mime_type && *mime != "text/plain")
        .map(|(_, ext)| (*ext).to_owned());
    let from_name = || {
        filename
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
    /// The charset its text is declared in, if any.
    fn charset(&self) -> Option<Cow<'_, str>> {
        self.content.content_type().and_then(charset_param)
    }

    /// The charset `blob`, this body's new content, must declare instead of
    /// the body's own, when the format that wrote its text moved it to
    /// another.
    fn redeclared(&self, blob: &Blob) -> Option<String> {
        let text = matches!(self.kind, LeafKind::Text | LeafKind::Html);
        let charset = blob.content.content_type().and_then(charset_param)?;
        let own = self
            .charset()
            .is_some_and(|own| own.eq_ignore_ascii_case(&charset));
        (text && !own).then(|| charset.into_owned())
    }

    /// `blob`, this body's new content, as written into the message: the
    /// encoded body and its transfer encoding.
    ///
    /// A body keeps its transfer encoding unless its new bytes cannot be sent
    /// under it: then text is written in quoted-printable, and anything else,
    /// or text in a charset whose bytes are not lines (UTF-16, UTF-32, by its
    /// label or its byte-order mark), in base64. No line of a body written as
    /// it is or in quoted-printable opens with `--`, which could read as a
    /// multipart delimiter.
    fn rewritten(&self, blob: &Blob, le: LineEnding) -> (Vec<u8>, Transfer) {
        let bytes = blob.content.as_bytes();
        let wide = blob
            .content
            .content_type()
            .and_then(charset_param)
            .is_some_and(|charset| is_wide(&charset))
            || Encoding::for_bom(bytes).is_some_and(|(encoding, _)| encoding != UTF_8);
        let text = matches!(self.kind, LeafKind::Text | LeafKind::Html) && !wide;
        let transfer = match (self.kind, self.transfer) {
            (LeafKind::Message, transfer) | (_, transfer @ Transfer::Base64) => transfer,
            _ if !text => Transfer::Base64,
            (_, Transfer::Identity)
                if encoding::is_seven_bit(blob.content.as_bytes())
                    && !encoding::opens_dashes(blob.content.as_bytes()) =>
            {
                Transfer::Identity
            }
            _ => Transfer::QuotedPrintable,
        };
        let encoded = match transfer {
            Transfer::Base64 => {
                let mut out = encoding::base64(blob.content.as_bytes(), le);
                out.truncate(out.len() - le.as_str().len().min(out.len()));
                out
            }
            Transfer::QuotedPrintable => encoding::quoted_printable(blob.content.as_bytes(), le),
            Transfer::Identity if text => encoding::with_line_ending(blob.content.as_bytes(), le),
            Transfer::Identity => blob.content.as_bytes().to_vec(),
        };
        (encoded, transfer)
    }
}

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
        let EncodeContext { blobs, removed, .. } = context;
        let le = self.le;
        let items = self.stream.items();
        let mut edits = headers::edits(items, le);
        let starts = self
            .starts
            .iter()
            .map(|start| start.rewritten(&self.raw, &edits))
            .collect::<Result<Vec<_>>>()?;
        edits.extend(starts.into_iter().flatten());
        let removed: HashSet<usize> = (0..self.bodies.len())
            .filter(|&i| removed.contains(&self.bodies[i].id))
            .collect();
        for (i, body) in self.bodies.iter().enumerate() {
            let Some(blob) = blobs.iter().find(|blob| blob.id == body.id) else {
                continue;
            };
            if removed.contains(&i) {
                continue;
            }
            let charset = body.redeclared(blob);
            let transfer = if blob.content.as_bytes() == body.content.as_bytes() {
                // Text moved to another charset may keep its bytes.
                if charset.is_none() {
                    continue;
                }
                body.transfer
            } else {
                if self.ends_its_part(body, blob) {
                    return Err(Error::redaction(
                        "a forwarded message's redaction would write a line that ends the part \
                         it is in",
                    ));
                }
                let (bytes, transfer) = body.rewritten(blob, le);
                edits.push(Edit::new(body.range.clone(), bytes));
                transfer
            };
            if body.unversioned && (charset.is_some() || transfer != body.transfer) {
                edits.push(Edit::insert(
                    body.fields_end,
                    format!("MIME-Version: 1.0{}", le.as_str()),
                ));
            }
            if let Some(charset) = charset {
                match body.content_type {
                    Some(index) => edits.push(self.headers.with_charset(index, &charset)),
                    None => edits.push(Edit::insert(
                        body.fields_end,
                        format!("Content-Type: text/plain; charset={charset}{}", le.as_str()),
                    )),
                }
            }
            if transfer != body.transfer {
                let line = format!(
                    "Content-Transfer-Encoding: {}{}",
                    transfer.as_str(),
                    le.as_str()
                );
                edits.push(match &body.transfer_field {
                    Some(range) => Edit::new(range.clone(), line),
                    None => Edit::insert(body.fields_end, line),
                });
            }
        }
        let removals = self.removals(&removed);
        // A field added where a removal ends belongs to the part kept after
        // it, which starts there when it has no header fields of its own; a
        // body written where one starts, the part kept before it, whose
        // empty body ends there.
        let inside = |edit: &Edit| {
            removals.iter().any(|gone| {
                let at_start = edit.range.is_empty() && edit.range.start == gone.range.start;
                gone.range.contains(&edit.range.start)
                    && edit.range.end <= gone.range.end
                    && !at_start
            })
        };
        edits.retain(|edit| !inside(edit));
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
pub(crate) struct EmlLoader;

impl DocumentLoader for EmlLoader {
    /// Decode `content` as a message: sanitized under `policy`
    /// ([`MailSanitizer`]), then read into its header stream and its bodies.
    async fn decode(&self, content: ContentData, policy: HiddenContentPolicy) -> Result<Document> {
        let sanitizer = MailSanitizer::new(policy);
        let (raw, stripped) = sanitizer.sanitize(content.as_bytes())?;
        let (native, blobs) = EmlDocument::read(raw, sanitizer)?;
        Ok(Document::new(FORMAT_ID, native, blobs).with_stripped(stripped))
    }
}

#[cfg(test)]
mod tests;
