//! [`Outline`]: a message as read, owned.
//!
//! Its MIME tree, each part's header fields by role and the raw bytes of their
//! values, and each leaf's decoded body, with the byte ranges the redaction
//! writes back over.

mod field;

use std::iter;
use std::ops::Range;

use bytes::Bytes;
use elide_core::{Error, Result};
use mail_parser::{ContentType, MessageParser, MessagePart, PartFlags, PartKind};

pub(crate) use self::field::{FieldRole, Shape};
use crate::encoding::{LineEnding, Octets};

/// The flags of a part whose structure is damaged, which a rewrite cannot
/// address faithfully.
const DAMAGED: [PartFlags; 4] = [
    PartFlags::MISSING_DELIMITER,
    PartFlags::FALLBACK_DELIMITER,
    PartFlags::NO_BLANK_LINE,
    PartFlags::UNTERMINATED,
];

/// A message as read.
#[derive(Debug)]
pub(crate) struct Outline {
    /// The line break the message is written with.
    pub(crate) le: LineEnding,
    /// The root part: the message's own header block and body.
    pub(crate) root: Node,
}

/// One MIME part.
#[derive(Debug)]
pub(crate) struct Node {
    /// The part's section, as IMAP numbers it: `1.2` is the second child of
    /// the first. A multipart root has none; a single-part root is `1`.
    pub(crate) section: String,
    /// Its header block, the blank line after it included.
    pub(crate) header: Range<usize>,
    /// Its body as written, still transfer-encoded.
    pub(crate) body: Range<usize>,
    /// Its header fields, in order.
    pub(crate) fields: Vec<Field>,
    /// Its type, lowercased; `text/plain` when it declares none.
    pub(crate) mime_type: String,
    /// The parameters of its `Content-Type` the outline reads.
    pub(crate) params: TypeParams,
    /// Its `Content-ID`, if it has one.
    pub(crate) content_id: Option<String>,
    /// Whether its `Content-Disposition` makes it an attachment.
    pub(crate) attachment: bool,
    /// Its children, or its body.
    pub(crate) content: Content,
}

/// The parameters of a part's `Content-Type` the outline reads, each `None`
/// when it declares none.
#[derive(Debug, Default)]
pub(crate) struct TypeParams {
    /// The `smime-type`, which says what an S/MIME part holds.
    pub(crate) smime_type: Option<String>,
    /// A multipart's `boundary`.
    pub(crate) boundary: Option<String>,
    /// A `multipart/related`'s `start`: the `Content-ID` of its root part.
    pub(crate) start: Option<String>,
    /// The charset a text part is in.
    pub(crate) charset: Option<String>,
}

impl TypeParams {
    /// Those `content_type` declares.
    fn of(content_type: Option<&ContentType<'_>>) -> Self {
        let param = |name| content_type.and_then(|ct| ct.attribute(name));
        Self {
            smime_type: param("smime-type").map(str::to_owned),
            boundary: param("boundary").map(str::to_owned),
            start: param("start").map(bare_id),
            charset: param("charset").map(str::to_owned),
        }
    }
}

/// What a [`Node`] holds.
#[derive(Debug)]
pub(crate) enum Content {
    /// A multipart's children, in order.
    Multipart(Vec<Node>),
    /// A leaf's body.
    Leaf(Leaf),
}

/// A leaf part's body.
#[derive(Debug)]
pub(crate) struct Leaf {
    /// What the body is.
    pub(crate) kind: LeafKind,
    /// How it is transfer-encoded.
    pub(crate) transfer: Transfer,
    /// What it is declared to hold when it is written as it is: `7bit` for a
    /// part declaring no transfer encoding.
    pub(crate) declared: Octets,
    /// The body with its transfer encoding taken off; text still in its
    /// charset.
    pub(crate) decoded: Bytes,
    /// The filename it is offered under, if any.
    pub(crate) filename: Option<String>,
}

/// What a [`Leaf`] body is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeafKind {
    /// Plain text.
    Text,
    /// HTML.
    Html,
    /// A message of its own (`message/rfc822`).
    Message,
    /// Anything else.
    Binary,
}

impl LeafKind {
    /// Whether the body is text a text format reads: plain text or HTML.
    pub(crate) fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::Html)
    }
}

/// How a body is transfer-encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transfer {
    /// Base64.
    Base64,
    /// Quoted-printable.
    QuotedPrintable,
    /// As written: `7bit`, `8bit`, or `binary`.
    Identity,
}

/// One header field.
#[derive(Debug)]
pub(crate) struct Field {
    /// Its name as written.
    pub(crate) name: String,
    /// Its whole line(s), the name and the closing line break included.
    pub(crate) range: Range<usize>,
    /// What it is.
    pub(crate) role: FieldRole,
    /// Where its value is in the raw bytes: from after the colon to the
    /// closing line break.
    pub(crate) value: Range<usize>,
}

impl Transfer {
    /// The `Content-Transfer-Encoding` value a body is written under.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Base64 => "base64",
            Self::QuotedPrintable => "quoted-printable",
            Self::Identity => "8bit",
        }
    }
}

impl Field {
    /// Whether the field is `name` (compared case-insensitively).
    pub(crate) fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    /// Whether the field is a MIME field, describing its part's content.
    pub(crate) fn is_mime(&self) -> bool {
        self.name
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("content-"))
    }
}

impl Node {
    /// Its last field `name` (compared case-insensitively): of a field
    /// repeated, the one its type and parameters are read from.
    pub(crate) fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().rfind(|field| field.is(name))
    }

    /// Whether it is a leaf, with a body rather than parts.
    pub(crate) fn is_leaf(&self) -> bool {
        matches!(self.content, Content::Leaf(_))
    }

    /// Its parts; none for a leaf.
    pub(crate) fn children(&self) -> &[Node] {
        match &self.content {
            Content::Multipart(children) => children,
            Content::Leaf(_) => &[],
        }
    }

    /// What this `multipart/signed` signs: its first part; `None` for any
    /// other part.
    pub(crate) fn signed_payload(&self) -> Option<&Node> {
        (self.mime_type == "multipart/signed")
            .then(|| self.children().first())
            .flatten()
    }

    /// What this part is unwrapped to: what it signs, signed parts within
    /// it unwrapped in turn, if it is a `multipart/signed`; else itself.
    pub(crate) fn unwrapped(&self) -> &Node {
        let mut node = self;
        while let Some(signed) = node.signed_payload() {
            node = signed;
        }
        node
    }

    /// The root part this `multipart/related`'s `start` names by its
    /// `Content-ID`; `None` when it has no `start`, or one naming no part.
    pub(crate) fn named_root(&self) -> Option<&Node> {
        let start = self.params.start.as_ref()?;
        if self.mime_type != "multipart/related" {
            return None;
        }
        self.children()
            .iter()
            .find(|child| child.content_id.as_ref() == Some(start))
    }

    /// The root part of this `multipart/related`: the child its `start` names
    /// by `Content-ID`, else its first (RFC 2387 §3.2), as it is once a
    /// `start` naming no child is taken out; `None` for any other part.
    pub(crate) fn related_root(&self) -> Option<&Node> {
        if self.mime_type != "multipart/related" {
            return None;
        }
        self.named_root().or(self.children().first())
    }

    /// Where the blank line ending the header block starts in `raw`: where a
    /// field is added.
    pub(crate) fn blank_line(&self, raw: &[u8]) -> usize {
        let end = self.header.end;
        if raw[..end].ends_with(b"\r\n") {
            end - 2
        } else {
            end.saturating_sub(1).max(self.header.start)
        }
    }
}

impl Outline {
    /// The outline of the message `raw`.
    ///
    /// # Errors
    ///
    /// - [`MalformedInput`](elide_core::ErrorKind::MalformedInput) if `raw`
    ///   is no message, or a part's structure is damaged.
    /// - [`ResourceLimit`](elide_core::ErrorKind::ResourceLimit) if it has
    ///   more parts, or header fields, than are read.
    pub(crate) fn read(raw: &[u8]) -> Result<Self> {
        let message = MessageParser::new()
            .max_encoded_nesting(0)
            .parse(raw)
            .ok_or_else(|| Error::malformed("the content is not an email message"))?;
        // A limit reached anywhere leaves the parts, or the header fields,
        // after it unread, and so written out as they are.
        let reached = |limit| message.parts().any(|part| part.flags().contains(limit));
        if reached(PartFlags::LIMIT_REACHED) {
            return Err(Error::resource_limit(
                "the message has more MIME parts than are read",
            ));
        }
        if reached(PartFlags::HEADER_LIMIT) {
            return Err(Error::resource_limit(
                "the message has more header fields than are read",
            ));
        }
        // A forwarded message is a blob of its own, its damage its own.
        for part in message.root().parts() {
            let flags = part.flags();
            if DAMAGED.iter().any(|&damage| flags.contains(damage)) {
                return Err(Error::malformed(format!(
                    "MIME part {} is damaged ({}), so it cannot be rewritten in place",
                    part.id(),
                    flags.names().collect::<Vec<_>>().join(", ")
                )));
            }
        }
        let root = message.root_part();
        let section = if root.is_multipart() { "" } else { "1" };
        Ok(Self {
            le: LineEnding::of(raw),
            root: node(&root, section.to_owned(), Within::default()),
        })
    }

    /// Every part, depth first, the root first.
    pub(crate) fn nodes(&self) -> impl Iterator<Item = &Node> {
        let mut stack = vec![&self.root];
        iter::from_fn(move || {
            let node = stack.pop()?;
            stack.extend(node.children().iter().rev());
            Some(node)
        })
    }
}

/// What a part sits in, which says how it is read.
#[derive(Debug, Clone, Copy, Default)]
struct Within {
    /// It sits in a `multipart/related`, however deep.
    related: bool,
    /// Its parent is a `multipart/digest`, whose parts are messages unless
    /// they say otherwise (RFC 2046 §5.1.5).
    digest: bool,
}

/// The node of `part`, at `section`, which sits `within` the parts around
/// it.
fn node(part: &MessagePart<'_>, section: String, within: Within) -> Node {
    let content_type = part.content_type();
    let mime_type = content_type.map_or_else(
        || {
            if within.digest {
                "message/rfc822"
            } else {
                "text/plain"
            }
            .to_owned()
        },
        |ct| {
            let subtype = ct.subtype().unwrap_or_default();
            format!("{}/{subtype}", ct.ctype()).to_ascii_lowercase()
        },
    );
    let params = TypeParams::of(content_type.as_ref());
    let content_id = part.content_id().map(bare_id);
    let attachment = part
        .content_disposition()
        .is_some_and(|disposition| disposition.ctype().eq_ignore_ascii_case("attachment"));
    // A `multipart/related`'s own `Content-Location` is the base its parts'
    // locations resolve against (RFC 2557 §4), so it is read as theirs are.
    let related = within.related || mime_type == "multipart/related";
    let children_within = Within {
        related,
        digest: mime_type == "multipart/digest",
    };
    let content = if part.is_multipart() {
        let children = part
            .children()
            .enumerate()
            .map(|(i, child)| {
                let section = if section.is_empty() {
                    (i + 1).to_string()
                } else {
                    format!("{section}.{}", i + 1)
                };
                node(&child, section, children_within)
            })
            .collect();
        Content::Multipart(children)
    } else {
        Content::Leaf(leaf(part, &mime_type))
    };
    Node {
        section,
        header: part.offset_header() as usize..part.offset_body() as usize,
        body: part.offset_body() as usize..part.offset_end() as usize,
        fields: part
            .headers()
            .iter()
            .map(|header| field(&header, related))
            .collect(),
        mime_type,
        params,
        content_id,
        attachment,
        content,
    }
}

/// The identifier `id` names, as a `Content-ID` and the `start` naming one
/// are compared.
pub(crate) fn bare_id(id: &str) -> String {
    id[id_span(id)].to_owned()
}

/// Where in `id` the identifier it names sits, as mail-parser reads it: what
/// the last pair of angle brackets holds (a `<` within a pair taken as text),
/// without the space around it, else all of it without the space or a stray
/// bracket at either end. Comments are not told apart, so one holding a
/// bracketed identifier before the real one names no other.
pub(crate) fn id_span(id: &str) -> Range<usize> {
    let trim = |range: Range<usize>, strip: &dyn Fn(char) -> bool| {
        let text = &id[range.clone()];
        let start = range.start + (text.len() - text.trim_start_matches(strip).len());
        let end = range.end - (text.len() - text.trim_end_matches(strip).len());
        start..end.max(start)
    };
    let space = |c: char| c.is_ascii_whitespace();
    let mut open = None;
    let mut last = None;
    for (at, byte) in id.bytes().enumerate() {
        match (open, byte) {
            (None, b'<') => open = Some(at + 1),
            (Some(start), b'>') => {
                let inner = trim(start..at, &|c| space(c) || c == '<');
                if !inner.is_empty() {
                    last = Some(inner);
                }
                open = None;
            }
            _ => (),
        }
    }
    last.unwrap_or_else(|| {
        let bare = trim(0..id.len(), &space);
        let text = &id[bare.clone()];
        let start = bare.start + (text.len() - text.trim_start_matches('<').len());
        let end = bare.end - (text.len() - text.trim_end_matches('>').len());
        trim(start..end.max(start), &space)
    })
}

/// The leaf body of `part`, of type `mime_type`.
fn leaf(part: &MessagePart<'_>, mime_type: &str) -> Leaf {
    // A forwarded message, in ASCII or UTF-8 (`message/global`), is a message
    // whatever it is written in: under a transfer encoding the parser leaves
    // it a binary leaf, which its filename must not name some other format
    // for.
    let kind = if matches!(mime_type, "message/rfc822" | "message/global") {
        LeafKind::Message
    } else {
        match part.kind() {
            PartKind::Text => LeafKind::Text,
            PartKind::Html => LeafKind::Html,
            PartKind::Message(_) => LeafKind::Message,
            PartKind::Binary | PartKind::InlineBinary | PartKind::Multipart => LeafKind::Binary,
        }
    };
    // The field's token, without the comments a field may carry after it,
    // read as the parser reads it to decode the body.
    let token = part
        .content_transfer_encoding()
        .map(|value| value.split('(').next().unwrap_or_default().trim());
    let transfer = match token {
        Some(token) if token.eq_ignore_ascii_case("base64") => Transfer::Base64,
        Some(token) if token.eq_ignore_ascii_case("quoted-printable") => Transfer::QuotedPrintable,
        _ => Transfer::Identity,
    };
    Leaf {
        kind,
        transfer,
        declared: match token {
            Some(token) if token.eq_ignore_ascii_case("8bit") => Octets::EightBit,
            Some(token) if token.eq_ignore_ascii_case("binary") => Octets::Binary,
            _ => Octets::SevenBit,
        },
        decoded: Bytes::from(part.decoded().into_owned()),
        filename: part.attachment_name().map(str::to_owned),
    }
}

/// The field of `header`, of a part that is `related` if it sits in a
/// `multipart/related`.
fn field(header: &mail_parser::Header<'_>, related: bool) -> Field {
    let name = header.raw_name().to_owned();
    let range = header.offset_field() as usize..header.offset_end() as usize;
    Field {
        role: FieldRole::of(&name, related),
        name,
        value: header.offset_start() as usize..range.end,
        range,
    }
}

#[cfg(test)]
mod tests;
