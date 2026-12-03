//! [`MailSanitizer`]: what a message carries besides what its reader sees,
//! taken out before it is read for detection, and checked again on its way
//! out.
//!
//! One walk over the message's parts plans every change, which are written
//! in one pass:
//!
//! - An encrypted message or part is refused: it cannot be read, so it cannot
//!   be redacted. Every part is checked before anything is planned.
//! - A signed part (`multipart/signed`) is unwrapped to what it signs: any
//!   redaction breaks the signature, which names its signer. Only the MIME
//!   fields of what it signs take its place, and an attachment keeps its
//!   disposition and filename. An opaque signature (S/MIME `signed-data`),
//!   which holds what it signs inside it, is refused, as it cannot be
//!   unwrapped.
//! - A multipart's preamble and epilogue, the text before its first part and
//!   after its last, which no reader shows, are taken out.
//! - Of the versions a `multipart/alternative` offers, only the last that
//!   holds HTML is kept, as it is the one a reader shows. The others are
//!   undisplayed copies of the same text, and two copies detected apart are
//!   two chances to leave a name behind.
//! - Each part's header fields go by their [role](FieldRole): routing and
//!   other metadata as the policy says, and every field no reader shows.

#[cfg(test)]
mod tests;

use std::ops::Range;

use elide_codec::StrippedContent;
use elide_core::redaction::{HiddenContent, HiddenContentPolicy};
use elide_core::{Error, Result};

use crate::edit::{self, Edit, Traced};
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
    policy: HiddenContentPolicy,
}

/// Where a part's header fields end up.
#[derive(Debug, Clone, Copy)]
enum Fields {
    /// In its own header; `root` when the `start` of the `multipart/related`
    /// around it names it by its `Content-ID`.
    Own { root: bool },
    /// Promoted into the signed part it is unwrapped from: only its MIME
    /// fields go up, and none of its dispositions if the signed part is an
    /// attachment, which keeps its own, nor its `Content-ID` if the signed
    /// part is a `root`, which a `start` names by its own.
    Promoted { attachment: bool, root: bool },
}

impl Fields {
    /// Whether `field` is dropped.
    fn drops(self, field: &Field) -> bool {
        match self {
            Self::Own { .. } => false,
            Self::Promoted { attachment, root } => {
                !field.is_mime()
                    || (attachment && field.is(DISPOSITION))
                    || (root && field.is(CONTENT_ID))
            }
        }
    }

    /// Whether the fields go into an attachment's header.
    fn into_attachment(self) -> bool {
        matches!(
            self,
            Self::Promoted {
                attachment: true,
                ..
            }
        )
    }

    /// Whether the part is the root a `start` names by its `Content-ID`,
    /// which then stays whatever the part is unwrapped to.
    fn root(self) -> bool {
        match self {
            Self::Own { root } | Self::Promoted { root, .. } => root,
        }
    }
}

/// The changes planned for a part: the edits to its header fields and to its
/// body, kept apart so a signed part can be written with its own, and what
/// each takes out.
#[derive(Default)]
struct Plan {
    header: Vec<Edit>,
    body: Vec<Edit>,
    stripped: Vec<HiddenContent>,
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
        let Self {
            header,
            body,
            stripped,
        } = child;
        self.body.extend(header);
        self.body.extend(body);
        self.stripped.extend(stripped);
    }
}

impl MailSanitizer {
    /// The sanitizer under `policy`.
    pub(crate) fn new(policy: HiddenContentPolicy) -> Self {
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
        refuse_unreadable(&outline)?;
        let planner = Planner {
            policy: self.policy,
            raw,
        };
        planner.part(&outline.root, Fields::Own { root: false })
    }
}

/// The planning of the changes one message needs under a policy.
struct Planner<'m> {
    policy: HiddenContentPolicy,
    /// The message.
    raw: &'m [u8],
}

impl Planner<'_> {
    /// The changes the part `node` needs, and the parts in it, its header
    /// fields ending up where `fields` says.
    fn part(&self, node: &Node, fields: Fields) -> Result<Plan> {
        let dropped = |field: &Field| fields.drops(field);
        let Content::Multipart(children) = &node.content else {
            return Ok(self.fields(node, dropped));
        };
        if node.mime_type == "multipart/signed"
            && let Some(signed) = children.first()
        {
            return self.unwrap(node, signed, fields);
        }
        let mut plan = self.fields(node, dropped);
        if let Some(start) = self.unmatched_start(node) {
            plan.header.push(start);
            plan.stripped.push(HiddenContent::DocumentId);
        }
        let outside = outside(self.raw, node, children);
        if !outside.is_empty() {
            plan.body.extend(outside.into_iter().map(Edit::remove));
            plan.stripped.push(HiddenContent::Undisplayed);
        }
        let kept = match node.mime_type.as_str() {
            "multipart/alternative" => children.iter().rposition(holds_html),
            _ => None,
        };
        // The root a `start` names by its `Content-ID`, which keeps it.
        let root = node.params.start.as_ref().and(node.related_root());
        let own = |child: &Node| Fields::Own {
            root: root.is_some_and(|root| std::ptr::eq(root, child)),
        };
        match kept {
            Some(kept) => {
                for _ in 1..children.len() {
                    plan.stripped.push(HiddenContent::Undisplayed);
                }
                plan.body.extend(all_but(children, kept));
                plan.nest(self.part(&children[kept], own(&children[kept]))?);
            }
            None => {
                for child in children {
                    plan.nest(self.part(child, own(child))?);
                }
            }
        }
        Ok(plan)
    }

    /// The edit taking out the `start` of the `multipart/related` `node` when
    /// it names none of its parts: it places nothing, and holds an
    /// identifier no redaction of a `Content-ID` reaches.
    fn unmatched_start(&self, node: &Node) -> Option<Edit> {
        if node.mime_type != "multipart/related" || node.related_root().is_some() {
            return None;
        }
        node.params.start.as_ref()?;
        let content_type = node.field("content-type")?;
        let start = header::mime(self.raw, content_type.value.clone())
            .params
            .start?;
        Some(Edit::remove(start.whole))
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
        let attachment = fields.into_attachment() || node.attachment;
        let root = fields.root();
        let replaced = |field: &Field| {
            fields.drops(field)
                || field.is("content-type")
                || field.is("content-transfer-encoding")
                || (field.is_mime()
                    && !(attachment && field.is(DISPOSITION))
                    && !(root && field.is(CONTENT_ID))
                    && promotes(signed, &field.name))
        };
        let mut plan = self.fields(node, replaced);
        let inner = self.part(signed, Fields::Promoted { attachment, root })?;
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
        plan.body.push(Edit::traced(node.body.start..end, content));
        // Its preamble and epilogue go with the wrapper, as they would from
        // any multipart.
        if let Content::Multipart(children) = &node.content
            && !outside(raw, node, children).is_empty()
        {
            plan.stripped.push(HiddenContent::Undisplayed);
        }
        plan.stripped.push(HiddenContent::Signature);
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
        let keeps_metadata = self.policy.metadata.treats_as_content();
        let mut plan = Plan::default();
        for field in &node.fields {
            let stripped = match field.role {
                FieldRole::Hidden(content) => Some(content),
                FieldRole::Metadata(content, ..) if !keeps_metadata => Some(content),
                _ => None,
            };
            let content = match (dropped(field), stripped) {
                (_, Some(content)) => Some(content),
                (true, None) => match field.role {
                    FieldRole::Content(_) if !field.is_mime() => Some(HiddenContent::Undisplayed),
                    FieldRole::Metadata(content, ..) => Some(content),
                    _ => None,
                },
                (false, None) => continue,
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
        || (signed.mime_type == "multipart/signed"
            && matches!(&signed.content, Content::Multipart(children)
                if children.first().is_some_and(|inner| promotes(inner, name))))
}

/// Refuse `outline` if a part of it cannot be read: one encrypted, or
/// signed opaquely, which holds what it signs inside its signature.
///
/// A forwarded message is a message of its own, which its loader refuses
/// in turn if it is kept; one the plan leaves out is read only here, so it
/// is looked into, as deep as forwards are followed ([`FORWARDS`]).
fn refuse_unreadable(outline: &Outline) -> Result<()> {
    refuse_within(outline, FORWARDS)
}

/// [`refuse_unreadable`], forwarded messages followed `depth` deep.
fn refuse_within(outline: &Outline, depth: usize) -> Result<()> {
    for node in outline.nodes() {
        if let Content::Leaf(leaf) = &node.content
            && leaf.kind == LeafKind::Message
        {
            let Some(depth) = depth.checked_sub(1) else {
                return Err(Error::resource_limit(format!(
                    "forwarded messages nest deeper than {FORWARDS}, past what is read"
                )));
            };
            // One that is no message is no part a reader opens as one.
            if let Ok(forwarded) = Outline::read(&leaf.decoded) {
                refuse_within(&forwarded, depth)?;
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
fn outside(raw: &[u8], node: &Node, children: &[Node]) -> Vec<Range<usize>> {
    let (Some(first), Some(last)) = (children.first(), children.last()) else {
        return Vec::new();
    };
    let body = &node.body;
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
        .into_iter()
        .filter(|range| raw[range.clone()].iter().any(|b| !b.is_ascii_whitespace()))
        .collect()
}

/// Whether `node` is HTML a reader shows as the message, or a multipart
/// holding such HTML: an HTML attachment is no rendition of it, and of a
/// `multipart/related` only its root is shown, the rest resources it places.
fn holds_html(node: &Node) -> bool {
    match &node.content {
        Content::Leaf(_) => node.mime_type == "text/html" && !node.attachment,
        Content::Multipart(_) if node.mime_type == "multipart/related" => {
            node.related_root().is_some_and(holds_html)
        }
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
    let mut edits = Vec::new();
    if kept > 0 {
        edits.push(Edit::remove(
            children[0].header.start..children[kept].header.start,
        ));
    }
    if let Some(last) = children.last().filter(|_| kept + 1 < children.len()) {
        edits.push(Edit::remove(children[kept].body.end..last.body.end));
    }
    edits
}
