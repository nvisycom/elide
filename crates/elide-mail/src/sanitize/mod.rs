//! [`MailSanitizer`]: what a reader does not see, taken out before detection.
//!
//! What a message carries besides what its reader sees is taken out before it
//! is read for detection, and checked again on its way out.
//!
//! One walk over the message's parts plans every change, which are written
//! in one pass:
//!
//! - An encrypted message or part is refused: it cannot be read, so it cannot
//!   be redacted. Every part is checked before anything is planned.
//! - A signed part (`multipart/signed`) is unwrapped to what it signs: any
//!   redaction breaks the signature, which names its signer. Only the MIME
//!   fields of what it signs take its place, an attachment keeps its
//!   disposition and filename, and a part keeps the location it is placed
//!   by. An opaque signature (S/MIME `signed-data`), which holds what it
//!   signs inside it, is refused, as it cannot be unwrapped.
//! - A multipart's preamble and epilogue, the text before its first part and
//!   after its last, which no reader shows, are taken out.
//! - Of the versions a `multipart/alternative` offers, only the last that
//!   holds HTML is kept, as it is the one a reader shows. The others are
//!   undisplayed copies of the same text, and two copies detected apart are
//!   two chances to leave a name behind.
//! - Each part's header fields go by their [role](FieldRole): the transport
//!   trace and the mailer and organization as the policy says for their kind,
//!   and every field no reader shows.

#[cfg(test)]
mod tests;

use std::iter;
use std::ops::Range;

use elide_codec::StrippedContent;
use elide_core::content::{ContentKind, EffectiveContentPolicy};
use elide_core::{Error, ErrorKind, Result};

use crate::edit::{self, Edit, Traced};
use crate::encoding::LineEnding;
use crate::header;
use crate::message::{Content, Field, FieldRole, LeafKind, Node, Outline};

/// The field that makes a part an attachment.
const DISPOSITION: &str = "content-disposition";

/// How deep forwarded messages are looked into for a part that cannot be
/// read: as deep as an engine follows documents nested in documents.
const FORWARDS: usize = 8;

/// The field a part is named by, as a `multipart/related`'s `start` names its
/// root.
const CONTENT_ID: &str = "content-id";

/// The field a part of a `multipart/related` is placed by, as the HTML beside
/// it names it.
const CONTENT_LOCATION: &str = "content-location";

/// The types of an encrypted part.
const ENCRYPTED: [&str; 4] = [
    "multipart/encrypted",
    "application/pkcs7-mime",
    "application/x-pkcs7-mime",
    "application/pgp-encrypted",
];

/// The types of an S/MIME part, which is encrypted unless its `smime-type`
/// says it is only signed.
const SMIME: [&str; 2] = ["application/pkcs7-mime", "application/x-pkcs7-mime"];

/// Takes a message's hidden content out under a policy, and checks a message
/// carries none.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MailSanitizer {
    policy: EffectiveContentPolicy,
}

/// Where a part's header fields end up.
#[derive(Debug, Clone, Copy, Default)]
struct Fields {
    /// Whether the part is in a `multipart/related` and has a `Content-ID`,
    /// which the parts beside it place it by (a `start`, an HTML `cid:`
    /// link), so it stays whatever the part is unwrapped to.
    identified: bool,
    /// How they are promoted into the signed part the part is unwrapped
    /// from; `None` while they stay in its own header.
    promoted: Option<Promotion>,
}

/// How a part's fields are promoted into the signed part it is unwrapped
/// from: only its MIME fields go up, but none the signed part keeps.
#[derive(Debug, Clone, Copy)]
struct Promotion {
    /// Whether the signed part is an attachment, which keeps its own
    /// dispositions.
    attachment: bool,
    /// Whether the signed part has a `Content-Location`, which keeps placing
    /// it where the parts beside it look for it.
    located: bool,
}

impl Fields {
    /// The fields of a part in its own header, `identified` within a
    /// `multipart/related` or not.
    fn own(identified: bool) -> Self {
        Self {
            identified,
            promoted: None,
        }
    }

    /// The fields of what the signed part `signed`, with these fields,
    /// signs, promoted into it.
    fn promoted(self, signed: &Node) -> Self {
        let above = self.promoted;
        Self {
            promoted: Some(Promotion {
                attachment: signed.attachment || above.is_some_and(|above| above.attachment),
                // Only a location that stays places it: one hidden goes.
                located: signed
                    .field(CONTENT_LOCATION)
                    .is_some_and(|field| !matches!(field.role, FieldRole::Hidden(_)))
                    || above.is_some_and(|above| above.located),
            }),
            ..self
        }
    }

    /// Whether the fields go into an attachment's header.
    fn attachment(self) -> bool {
        self.promoted.is_some_and(|promotion| promotion.attachment)
    }

    /// Whether `field` is one the signed part they are promoted into keeps
    /// of its own: its dispositions, if it is an attachment, its
    /// `Content-ID`, if the parts beside it place it by that, and its
    /// `Content-Location`, if it has one.
    fn kept_above(self, field: &Field) -> bool {
        let located = self.promoted.is_some_and(|promotion| promotion.located);
        (self.attachment() && field.is(DISPOSITION))
            || (self.identified && field.is(CONTENT_ID))
            || (located && field.is(CONTENT_LOCATION))
    }

    /// Whether `field` is dropped.
    fn drops(self, field: &Field) -> bool {
        self.promoted.is_some() && (!field.is_mime() || self.kept_above(field))
    }
}

/// The changes planned for a part: the edits to its header fields and to its
/// body, kept apart so a signed part can be written with its own, and what
/// each takes out.
#[derive(Default)]
struct Plan {
    header: Vec<Edit>,
    body: Vec<Edit>,
    stripped: Vec<ContentKind>,
}

impl Plan {
    /// The part's every edit.
    fn edits(self) -> Vec<Edit> {
        let mut edits = self.header;
        edits.extend(self.body);
        edits
    }

    /// The changes of `child`, a part in this one's body, too.
    fn nest(&mut self, child: Self) {
        self.body.extend(child.header);
        self.body.extend(child.body);
        self.stripped.extend(child.stripped);
    }
}

impl MailSanitizer {
    /// The sanitizer under `policy`.
    pub(crate) fn new(policy: EffectiveContentPolicy) -> Self {
        Self { policy }
    }

    /// `raw` without its hidden content, traced back onto `raw`, and what
    /// was taken out.
    ///
    /// # Errors
    ///
    /// - [`CapabilityUnavailable`](elide_core::ErrorKind::CapabilityUnavailable)
    ///   if the message or a part of it is encrypted.
    /// - As [`Outline::read`] for a message that does not read.
    pub(crate) fn sanitize(&self, raw: &[u8]) -> Result<(Traced, StrippedContent)> {
        let plan = self.plan(raw)?;
        let mut stripped = StrippedContent::new();
        for &content in &plan.stripped {
            stripped.record(content, None, 1);
        }
        Ok((edit::apply_traced(raw, plan.edits())?, stripped))
    }

    /// Check that `raw` carries nothing [`sanitize`](Self::sanitize) would take
    /// out.
    ///
    /// # Errors
    ///
    /// [`Sanitization`](elide_core::ErrorKind::Sanitization) if it does, and as
    /// [`sanitize`](Self::sanitize) otherwise.
    pub(crate) fn check(&self, raw: &[u8]) -> Result<()> {
        match self.plan(raw)?.stripped.first() {
            Some(content) => Err(Error::sanitization(format!(
                "the message still carries hidden content ({content:?})"
            ))),
            None => Ok(()),
        }
    }

    /// Every change `raw` needs.
    fn plan(&self, raw: &[u8]) -> Result<Plan> {
        let outline = Outline::read(raw)?;
        refuse_unreadable(&outline, FORWARDS)?;
        let planner = Planner {
            policy: self.policy,
            raw,
        };
        planner.part(&outline.root, Fields::default())
    }
}

/// The planning of the changes one message needs under a policy.
struct Planner<'m> {
    policy: EffectiveContentPolicy,
    /// The message.
    raw: &'m [u8],
}

impl Planner<'_> {
    /// The changes the part `node` needs, and the parts in it, its header
    /// fields ending up where `fields` says.
    fn part(&self, node: &Node, fields: Fields) -> Result<Plan> {
        let dropped = |field: &Field| fields.drops(field);
        if node.is_leaf() {
            return Ok(self.fields(node, dropped));
        }
        if let Some(signed) = node.signed_payload() {
            return self.unwrap(node, signed, fields);
        }
        let mut plan = self.fields(node, dropped);
        if let Some(start) = self.unmatched_start(node) {
            plan.header.extend(start.removed());
            plan.stripped.push(ContentKind::Identifier);
        }
        plan.header.extend(self.retyped_root(node));
        let mut outside = outside(self.raw, node).peekable();
        if outside.peek().is_some() {
            plan.body.extend(outside.map(Edit::remove));
            plan.stripped.push(ContentKind::Undisplayed);
        }
        let children = node.children();
        let kept = match node.mime_type.as_str() {
            "multipart/alternative" => children.iter().rposition(holds_html),
            _ => None,
        };
        let planned = match kept {
            Some(kept) => {
                plan.stripped
                    .extend(iter::repeat_n(ContentKind::Undisplayed, children.len() - 1));
                plan.body.extend(all_but(children, kept));
                &children[kept..=kept]
            }
            None => children,
        };
        // In a `multipart/related` a part is placed by its `Content-ID`,
        // which it keeps.
        let related = node.mime_type == "multipart/related";
        for child in planned {
            let fields = Fields::own(related && child.content_id.is_some());
            plan.nest(self.part(child, fields)?);
        }
        Ok(plan)
    }

    /// The `start` of the `multipart/related` `node`, to be taken out, when
    /// it names none of its parts: it places nothing, and holds an
    /// identifier no redaction of a `Content-ID` reaches.
    fn unmatched_start(&self, node: &Node) -> Option<header::Param> {
        if node.mime_type != "multipart/related" || node.named_root().is_some() {
            return None;
        }
        let content_type = node.field("content-type")?;
        header::mime(self.raw, content_type.value.clone())
            .params
            .start
    }

    /// The edit writing the `type` of the `multipart/related` `node` as the
    /// type of what its signed root is unwrapped to, where it names another:
    /// a reader takes it for the root's (RFC 2387).
    fn retyped_root(&self, node: &Node) -> Option<Edit> {
        let unwrapped = node.related_root()?.signed_payload()?.unwrapped();
        let content_type = node.field("content-type")?;
        let root_type = header::mime(self.raw, content_type.value.clone())
            .params
            .root_type?;
        let declared = String::from_utf8_lossy(&self.raw[root_type.clone()]);
        let mime_type = &unwrapped.mime_type;
        (!declared
            .trim()
            .trim_matches('"')
            .eq_ignore_ascii_case(mime_type))
        .then(|| Edit::new(root_type, format!("\"{mime_type}\"")))
    }

    /// The changes that replace the signed `node` with what it signs,
    /// `signed`, itself sanitized.
    ///
    /// `signed`'s MIME fields take the place of those describing the signed
    /// structure (its type and transfer encoding) and of any `signed` has
    /// too; its other fields, which describe no message, are dropped. The
    /// rest stay but as the policy takes them out: an attachment's
    /// disposition and filename, over any disposition `signed` has, and the
    /// message's own fields, its sender and subject among them. `node`'s own
    /// fields end up where `fields` says, as it may itself be unwrapped.
    fn unwrap(&self, node: &Node, signed: &Node, fields: Fields) -> Result<Plan> {
        let inner_fields = fields.promoted(node);
        let replaced = |field: &Field| {
            fields.drops(field)
                || field.is("content-type")
                || field.is("content-transfer-encoding")
                || (field.is_mime()
                    && !inner_fields.kept_above(field)
                    && promotes(signed, &field.name))
        };
        let mut plan = self.fields(node, replaced);
        let inner = self.part(signed, inner_fields)?;
        let raw = self.raw;
        let promoted = edit::apply_within(
            raw,
            signed.header.start..signed.blank_line(raw),
            inner.header,
        )?;
        let content = edit::apply_within(raw, signed.body.clone(), inner.body)?;
        // The root's body runs to the end, its epilogue with it.
        let end = if node.section.is_empty() {
            raw.len()
        } else {
            node.body.end
        };
        let blank = node.blank_line(raw);
        plan.header.push(Edit::traced(blank..blank, promoted));
        // Untyped, it is of the type its place gives it, which in a digest
        // is a message: the type it was read as goes with it.
        if signed.field("content-type").is_none() {
            let le = LineEnding::of(raw);
            let line = format!("Content-Type: {}{}", signed.mime_type, le.as_str());
            plan.header.push(Edit::insert(blank, line));
        }
        plan.body.push(Edit::traced(node.body.start..end, content));
        // Its preamble and epilogue go with the wrapper, as they would from
        // any multipart.
        if outside(raw, node).next().is_some() {
            plan.stripped.push(ContentKind::Undisplayed);
        }
        plan.stripped.push(ContentKind::Signature);
        plan.stripped.extend(inner.stripped);
        Ok(plan)
    }

    /// The header fields of `node` the policy takes out, and those `dropped`
    /// names, each removed once.
    ///
    /// A dropped field is recorded as what it is hidden content of (metadata
    /// as such even where the policy keeps it), or as undisplayed if it is
    /// text a reader shows; a MIME field it drops is replaced, not taken
    /// out, and goes unrecorded.
    fn fields(&self, node: &Node, dropped: impl Fn(&Field) -> bool) -> Plan {
        let mut plan = Plan::default();
        for field in &node.fields {
            let dropped = dropped(field);
            let content = match field.role {
                FieldRole::Hidden(content) => Some(content),
                FieldRole::Metadata { kind, .. } if dropped || !self.policy.keeps(kind) => {
                    Some(kind)
                }
                FieldRole::Content(_) if dropped && !field.is_mime() => {
                    Some(ContentKind::Undisplayed)
                }
                _ if dropped => None,
                _ => continue,
            };
            plan.header.push(Edit::remove(field.range.clone()));
            plan.stripped.extend(content);
        }
        plan
    }
}

/// Whether `signed`, promoted in place of the signature around it, comes
/// with a field `name`: its own, or one promoted into it from what it signs
/// in turn, as a part signed twice is unwrapped twice.
fn promotes(signed: &Node, name: &str) -> bool {
    signed.field(name).is_some()
        || signed
            .signed_payload()
            .is_some_and(|inner| promotes(inner, name))
}

/// Refuse `outline` if a part of it cannot be read: one encrypted, or
/// signed opaquely, which holds what it signs inside its signature.
///
/// A forwarded message is a message of its own, which its loader refuses
/// in turn if it is kept; one the plan leaves out is read only here, so it
/// is looked into, `depth` forwards deep ([`FORWARDS`] from a message).
fn refuse_unreadable(outline: &Outline, depth: usize) -> Result<()> {
    for node in outline.nodes() {
        if let Content::Leaf(leaf) = &node.content
            && leaf.kind == LeafKind::Message
        {
            let Some(depth) = depth.checked_sub(1) else {
                return Err(Error::resource_limit(format!(
                    "forwarded messages nest deeper than {FORWARDS}, past what is read"
                )));
            };
            // One that is no message is no part a reader opens as one, but
            // one too large to read is not looked past.
            match Outline::read(&leaf.decoded) {
                Ok(forwarded) => refuse_unreadable(&forwarded, depth)?,
                Err(error) if error.kind() == ErrorKind::ResourceLimit => return Err(error),
                Err(_) => {}
            }
            continue;
        }
        let mime_type = node.mime_type.as_str();
        if !ENCRYPTED.contains(&mime_type) {
            continue;
        }
        // Only signed by what it says, which nothing checks: it is refused
        // all the same, as nothing here unwraps it.
        let signed = SMIME.contains(&mime_type)
            && node
                .params
                .smime_type
                .as_deref()
                .is_some_and(|kind| kind.eq_ignore_ascii_case("signed-data"));
        return Err(Error::capability_unavailable(if signed {
            format!(
                "the message is signed opaquely ({mime_type}; smime-type=signed-data), so \
                 what it signs cannot be unwrapped and read"
            )
        } else {
            format!("the message is encrypted ({mime_type}), so it cannot be read")
        }));
    }
    Ok(())
}

/// The text of the multipart `node` outside its `children`, its preamble and
/// its epilogue, each where it holds more than space: no reader shows either.
///
/// The preamble runs to the line of the first delimiter, and the epilogue
/// from the line after the closing one to the end of the body.
fn outside<'r>(raw: &'r [u8], node: &Node) -> impl Iterator<Item = Range<usize>> + 'r {
    let children = node.children();
    let body = node.body.clone();
    let ranges = match (children.first(), children.last()) {
        (Some(first), Some(last)) => {
            let line_after = |at: usize| {
                raw[at..body.end]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map(|len| at + len + 1)
            };
            let delimiter = first.header.start.saturating_sub(1).max(body.start);
            let preamble = body.start
                ..raw[body.start..delimiter]
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map_or(body.start, |at| body.start + at + 1);
            let epilogue = line_after(last.body.end)
                .and_then(line_after)
                .map_or(body.end..body.end, |start| start..body.end);
            [preamble, epilogue]
        }
        // A leaf has neither.
        _ => [body.start..body.start, body.end..body.end],
    };
    ranges
        .into_iter()
        .filter(move |range| raw[range.clone()].iter().any(|b| !b.is_ascii_whitespace()))
}

/// Whether `node` is HTML a reader shows as the message, or a multipart
/// holding such HTML: an attachment, HTML or a multipart holding it, is no
/// rendition of it.
fn holds_html(node: &Node) -> bool {
    !node.attachment && shows_html(node)
}

/// Whether `node`, whatever its disposition, is HTML or a multipart holding
/// HTML a reader shows. Of a `multipart/related` only its root is shown, the
/// rest resources it places, and the root's disposition is not read (RFC
/// 2387), nor that of what a signed root signs, which takes its place.
fn shows_html(node: &Node) -> bool {
    match &node.content {
        Content::Leaf(_) => node.mime_type == "text/html",
        Content::Multipart(_) if node.mime_type == "multipart/related" => node
            .related_root()
            .is_some_and(|root| shows_html(root.unwrapped())),
        Content::Multipart(children) => children.iter().any(holds_html),
    }
}

/// The edits that remove every child of `children` but `kept`, with the
/// delimiter lines that opened them.
///
/// A part runs up to the line break before the next delimiter, so the
/// children before `kept` go from the first's start to `kept`'s, and those
/// after it from `kept`'s end to the last's.
fn all_but(children: &[Node], kept: usize) -> Vec<Edit> {
    let kept_part = &children[kept];
    let before = children[..kept]
        .first()
        .map(|first| Edit::remove(first.header.start..kept_part.header.start));
    let after = children[kept + 1..]
        .last()
        .map(|last| Edit::remove(kept_part.body.end..last.body.end));
    before.into_iter().chain(after).collect()
}
