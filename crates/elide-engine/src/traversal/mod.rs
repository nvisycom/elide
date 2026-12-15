//! The orchestrator's part-tree traversal, shared by analysis and redaction.
//!
//! It is one recursive walk both analysis and redaction drive, and the two
//! phase visitors that drive it.
//!
//! A document is a tree: its streams are the leaves, and each of its [`Blob`]s
//! decodes into a child document of its own. Analyzing and redacting walk that
//! tree the same way — number each part, handle the stream leaves, recurse into
//! each blob, enforce the depth limit — and differ only in *what* a stream leaf
//! does and whether a blob child folds back. A [`Walk`] owns the shared
//! structure; a [`PartVisitor`] supplies the per-phase leaf behavior.
//! [`Analyze`] and [`Redact`] are the two phase visitors, and [`Read`] reads
//! data at given locations without changing anything.
//!
//! [`Blob`]: elide_codec::Blob

mod phase;
mod walk;

use elide_codec::content::ContentData;
use elide_codec::{Document, StreamMut};
use elide_core::Result;
use elide_core::content::EffectiveContentPolicy;

pub(crate) use self::phase::{Analyze, Read, Redact};
pub(crate) use self::walk::Walk;
use crate::Orchestrator;
use crate::part_id::PartId;
use crate::pipeline::BoxFuture;
use crate::report::Seen;

/// How deep the walk descends into nested containers before erroring.
///
/// A container part that is itself a container is recursed into so its own
/// parts are handled; a document is at most a handful of levels deep in
/// practice (a mailbox → a message → an attached DOCX → its embedded
/// spreadsheet → its media is a path of depth 4). The bound exists only to stop
/// an adversarial or self-referential archive — a zip that contains itself —
/// from recursing without end; exceeding it is a hard error, not a silent stop,
/// so nothing nested is left un-analyzed or un-redacted.
pub(crate) const MAX_CONTAINER_DEPTH: usize = 8;

/// The per-phase behavior a [`Walk`] drives at each leaf: what a level's
/// streams do, and whether a recursed blob child folds its re-encoded bytes
/// back into its parent.
///
/// Analysis and redaction each implement this over their own mutable state
/// (report / artifacts); the walk itself is phase-agnostic.
pub(crate) trait PartVisitor: Send {
    /// Whether the walk refuses a stream no pipeline claims that holds hidden
    /// content the policy keeps, which analysis or redaction would pass
    /// through as it was. A read changes nothing, so it does not.
    const GUARDS_KEPT_HIDDEN: bool = true;

    /// Handle a level's streams, each paired with its [`PartId`]. Analysis
    /// batches them into one provider round-trip and scatters the results;
    /// redaction applies each stream's report entry in place. Returns whether
    /// any of them changed the document (redaction), so a parent knows to fold
    /// a child back; analysis returns `false` (it mutates the report, not the
    /// document).
    fn visit_streams<'a>(
        &'a mut self,
        orchestrator: &'a Orchestrator,
        streams: Vec<(PartId, StreamMut<'a>)>,
        policy: EffectiveContentPolicy,
    ) -> BoxFuture<'a, Result<bool>>;

    /// How a blob's `child` folds back into its parent: kept as-is, replaced by
    /// the child's re-encoded bytes, or removed. Analysis always keeps;
    /// redaction re-encodes a changed child, keeps an unchanged one, and
    /// removes one no codec can read.
    ///
    /// # Errors
    ///
    /// A re-encode failure of the changed child.
    fn fold_child(&mut self, child: Child<'_>) -> Result<Fold>;

    /// The record the walk adds what each document's decode did to: the hidden
    /// content it stripped, and the charset it read its text in when not UTF-8.
    fn seen(&mut self) -> &mut Seen;

    /// Whether the walk decodes and descends into the blob `part`. Analysis and
    /// redaction enter every blob; a read enters only those holding a part it
    /// reads, so an embedding it has no use for is not decoded.
    fn enters(&self, _part: &PartId) -> bool {
        true
    }
}

/// A blob after the walk tried to decode it.
pub(crate) enum Child<'a> {
    /// Decoded into its own document and walked. `changed` holds when anything
    /// in its subtree changed it: a redaction, or the decode-time sanitizing
    /// that makes it differ from the parent's blob bytes.
    Decoded {
        /// The decoded child document.
        document: &'a Document,
        /// Whether the child differs from the parent's blob bytes.
        changed: bool,
    },
    /// The blob cannot be redacted: no codec can read it (none is registered
    /// for it, or the one that is rejected its bytes).
    Unredactable,
}

/// How a blob folds back into its parent document.
pub(crate) enum Fold {
    /// Leave the parent's blob bytes untouched.
    Keep,
    /// Replace the parent's blob with this content, its bytes and the content
    /// type it declares.
    Replace(ContentData),
    /// Remove the blob from the parent: content no codec can read cannot be
    /// redacted, so it is dropped rather than shipped as-is.
    Remove,
}
