//! [`Walk`]: the one recursive part-tree walk both phases drive.

use elide_codec::content::ContentData;
use elide_codec::{Document, LocalId, StreamMut};
use elide_core::content::{ContentClass, EffectiveContentPolicy};
use elide_core::{Error, ErrorKind, Result};

use super::{Child, Fold, MAX_CONTAINER_DEPTH, PartVisitor};
use crate::Orchestrator;
use crate::part_id::PartId;
use crate::pipeline::BoxFuture;

/// A recursive walk of a document's part tree, driving a [`PartVisitor`] at
/// each leaf.
///
/// Bundles the two things constant across the recursion — the `orchestrator`
/// (for decoding blobs) and the `visitor` (the per-phase leaf behavior) — so
/// [`parts`] recurses on `self` with only the document and its prefix as its
/// moving cursor.
///
/// [`parts`]: Self::parts
pub(crate) struct Walk<'a, V: PartVisitor> {
    orchestrator: &'a Orchestrator,
    visitor: &'a mut V,
}

impl<'a, V: PartVisitor> Walk<'a, V> {
    /// A walk of `orchestrator`'s document tree, driving `visitor`.
    pub(crate) fn new(orchestrator: &'a Orchestrator, visitor: &'a mut V) -> Self {
        Self {
            orchestrator,
            visitor,
        }
    }

    /// Walk `document`'s part tree under `prefix`, driving the visitor at each
    /// leaf.
    ///
    /// Streams of a level are collected and handed to [`visit_streams`]
    /// together; blobs are decoded (through the orchestrator's registry) into
    /// their own child documents and recursed (post-order), each child then
    /// offered to [`fold_child`]. Returns whether anything in this subtree
    /// changed the document, threaded up so a parent folds a child back only
    /// when its recursion changed it.
    ///
    /// A blob whose path is deeper than [`MAX_CONTAINER_DEPTH`] is a hard
    /// error. A blob no codec can read is offered to the visitor as
    /// [`Child::Unredactable`]; any other decode failure is a hard error.
    ///
    /// [`visit_streams`]: PartVisitor::visit_streams
    /// [`fold_child`]: PartVisitor::fold_child
    pub(crate) fn parts<'s>(
        &'s mut self,
        document: &'s mut Document,
        prefix: &'s PartId,
    ) -> BoxFuture<'s, Result<bool>> {
        Box::pin(async move {
            // What decode stripped from this document, each item at the part it
            // came from or with, and who stripped it, as the document's own
            // resolution of the policy says.
            let resolved = document.effective_policy();
            let seen = self.visitor.seen();
            for entry in document.stripped().iter() {
                let part = entry
                    .at
                    .map_or_else(|| prefix.clone(), |at| prefix.child(at));
                seen.stripped.record(
                    part,
                    entry.class,
                    entry.count,
                    resolved.stripped_by(entry.class),
                );
            }
            if let Some(charset) = document.charset() {
                seen.charsets.record(prefix.clone(), charset);
            }
            // Every embedded document is decoded under the policy asked of its
            // parent, resolved against its own format, so one policy governs
            // the whole tree.
            let policy = document.hidden_content_policy().clone();
            // The blobs are cloned out so no borrow is held across the recursion,
            // which needs a fresh `&mut document` to fold back; the streams are
            // then lent for the leaf action.
            let blobs: Vec<(LocalId, PartId, ContentData, String)> = document
                .blobs()
                .iter()
                .map(|blob| {
                    (
                        blob.id.clone(),
                        prefix.child(blob.id.clone()),
                        blob.content.clone(),
                        blob.hint.clone(),
                    )
                })
                .collect();
            // A document's first stream is its own content, keyed under the
            // document's path; each later stream keys under its local id.
            let streams = document
                .streams_mut()
                .into_iter()
                .enumerate()
                .map(|(i, (id, stream))| {
                    let part = if i == 0 {
                        prefix.clone()
                    } else {
                        prefix.child(id)
                    };
                    (part, stream)
                })
                .collect::<Vec<_>>();
            // What no pipeline claims passes through unanalyzed, unless it is
            // hidden content the policy keeps: nothing would detect in it or
            // erase it, so it would ship as it was.
            if V::GUARDS_KEPT_HIDDEN {
                for (part, stream) in &streams {
                    if !self.orchestrator.pipelines().any(|p| p.matches(stream)) {
                        refuse_kept_hidden(part, stream, resolved)?;
                    }
                }
            }

            let mut changed = self
                .visitor
                .visit_streams(self.orchestrator, streams, resolved)
                .await?;

            // Blobs are nested containers: decode, recurse, fold back. Post-order,
            // so a child re-encodes its own subtree before its parent assembles it.
            // `replace_blob` needs a fresh `&mut document`, so the folds are staged
            // and applied after the recursion releases the borrow.
            let mut folds: Vec<(LocalId, Fold)> = Vec::new();
            for (id, part_id, content, hint) in blobs {
                if !self.visitor.enters(&part_id) {
                    continue;
                }
                if part_id.depth() > MAX_CONTAINER_DEPTH {
                    return Err(Error::malformed(format!(
                        "container nesting exceeds the depth limit of {MAX_CONTAINER_DEPTH} \
                         at part `{part_id}`"
                    )));
                }
                let fold = match self
                    .orchestrator
                    .registry()
                    .decode(content, &hint, &policy)
                    .await
                {
                    Ok(mut child) => {
                        let subtree_changed = self.parts(&mut child, &part_id).await?;
                        self.visitor.fold_child(Child::Decoded {
                            changed: subtree_changed || child.changed_at_decode(),
                            document: &child,
                        })?
                    }
                    Err(error) if is_undecodable(&error) => {
                        self.visitor.seen().stripped.record(
                            part_id,
                            ContentClass::Unreadable,
                            1,
                            resolved.stripped_by(ContentClass::Unreadable),
                        );
                        self.visitor.fold_child(Child::Unredactable)?
                    }
                    Err(error) => return Err(error),
                };
                folds.push((id, fold));
            }
            for (id, fold) in folds {
                match fold {
                    Fold::Keep => {}
                    Fold::Replace(content) => {
                        document.replace_blob(&id, content)?;
                        changed = true;
                    }
                    Fold::Remove => {
                        document.remove_blob(&id)?;
                        changed = true;
                    }
                }
            }
            Ok(changed)
        })
    }
}

/// Whether a blob's decode `error` means no codec can read it: none is
/// registered for its hint, or the one that is rejected its bytes. Any other
/// failure (a resource limit, a provider error) is not about the blob's
/// readability and propagates.
///
/// So the same structure is refused at the top and removed when nested: a
/// document whose own format refuses it (an office package with a part or
/// vocabulary nobody reviewed) is an error to its caller, while the same
/// document embedded in another is unreadable content of its parent, stripped
/// and recorded as [`ContentClass::Unreadable`] so the parent still redacts. A
/// resource limit is different: a decompression bomb nested anywhere fails the
/// whole document rather than be quietly dropped.
fn is_undecodable(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::CapabilityUnavailable | ErrorKind::MalformedInput
    )
}

/// Refuse `stream`, the part `id` no pipeline claims, when it holds hidden
/// content `policy` keeps: nothing would detect in it or erase it, so it would
/// ship as it was. Visible content no pipeline claims passes through.
///
/// # Errors
///
/// [`CapabilityUnavailable`](elide_core::ErrorKind::CapabilityUnavailable) for
/// such a stream.
fn refuse_kept_hidden(
    id: &PartId,
    stream: &StreamMut<'_>,
    policy: EffectiveContentPolicy,
) -> Result<()> {
    let class = stream.class();
    if class.is_visible() || !policy.keeps(class) {
        return Ok(());
    }
    Err(Error::capability_unavailable(format!(
        "part `{id}` holds {class} content the policy keeps, but no {} pipeline is \
         registered to detect in it or erase it",
        stream.modality()
    )))
}
