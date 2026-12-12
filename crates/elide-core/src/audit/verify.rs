//! [`AuditLog::verify`]: the tamper check on a trail.

use super::{AuditDigest, AuditKind, AuditLog};
use crate::modality::Modality;
use crate::{Error, Result};

impl<M: Modality> AuditLog<M> {
    /// Verify the DAG: the trail is intact and pinned to a single tip.
    ///
    /// Checks, in one pass, that
    ///
    /// - every event's [`hash`] recomputes from its payload and parents (no
    ///   event was altered);
    /// - every parent an event names is the hash of an *earlier* event (no
    ///   dangling link, no forward reference, no reorder that moves a parent
    ///   after its child);
    /// - every [`Redacted`] event names a [`Selected`] event among its own
    ///   first-parent ancestors, the decision it applied, so a redaction never
    ///   applies a selection from a trail a fusion absorbed; and
    /// - the DAG has exactly **one sink** and it is the last event, while every
    ///   other event is some later event's parent: an appended tail event, an
    ///   inserted orphan (origin) event, or a deleted leaf below the tip leaves
    ///   either a second sink or an unreferenced event, and is caught here.
    ///
    /// Independent sibling events (two recognizers that later fuse) have no
    /// ordering between them, so a permutation that keeps every parent before
    /// its children is an equivalent DAG, not a tamper.
    ///
    /// What it cannot catch is a trail rewritten whole. The hashes are unkeyed,
    /// so whoever rewrites every event can recompute every hash; and a trail
    /// cut back to an earlier event, its tip dropped, is a shorter trail that
    /// is intact in its own right. Both need the trail's tip compared against
    /// one held where its writer cannot change it: see `Report::digest` in
    /// `elide-engine`, which anchors a whole report.
    ///
    /// A trail deserializes only once it verifies.
    ///
    /// Returns `Ok(())` for an intact DAG (an empty log trivially passes), or
    /// an [`Error`] of kind [`ErrorKind::Integrity`] naming the first break.
    /// This is the tamper check to run on a loaded trail.
    ///
    /// [`Redacted`]: super::redaction::Redacted
    /// [`Selected`]: super::redaction::Selected
    /// [`hash`]: super::AuditEvent::hash
    /// [`ErrorKind::Integrity`]: crate::ErrorKind::Integrity
    pub fn verify(&self) -> Result<()> {
        let mut seen: Vec<AuditDigest> = Vec::with_capacity(self.events.len());
        // Which earlier events are named as a parent by some later event; the
        // events NOT in here at the end are the sinks.
        let mut referenced: Vec<AuditDigest> = Vec::with_capacity(self.events.len());

        for (index, event) in self.events.iter().enumerate() {
            for parent in &event.parents {
                if !seen.contains(parent) {
                    return Err(Error::integrity(format!(
                        "audit event at index {index} names an unknown parent"
                    )));
                }
                if !referenced.contains(parent) {
                    referenced.push(*parent);
                }
            }
            if event.digest() != event.hash {
                return Err(Error::integrity(format!(
                    "audit event at index {index} was altered: hash mismatch"
                )));
            }
            if let AuditKind::Redacted(redaction) = &event.kind {
                let applied = self
                    .ancestry(Some(index))
                    .skip(1)
                    .find_map(|e| match &e.kind {
                        AuditKind::Selected(s) if e.hash == redaction.selection => Some(s),
                        _ => None,
                    });
                let Some(applied) = applied else {
                    return Err(Error::integrity(format!(
                        "audit event at index {index} is a redaction naming no selection on its line"
                    )));
                };
                if redaction.leak_profile < applied.leak_profile {
                    return Err(Error::integrity(format!(
                        "audit event at index {index} is a redaction leakier than its selection allows"
                    )));
                }
            }
            // Each event is a distinct DAG node: a repeated hash would let a
            // duplicated event stand in as another's referenced parent, masking
            // an insertion. A genuine trail never repeats one (timestamps
            // differ), so a duplicate is a tamper.
            if seen.contains(&event.hash) {
                return Err(Error::integrity(format!(
                    "audit event at index {index} is a duplicate"
                )));
            }
            seen.push(event.hash);
        }

        // Exactly one sink, and it is the last event: every event except the
        // last must be referenced as a parent.
        if let Some((last, rest)) = self.events.split_last() {
            for (index, event) in rest.iter().enumerate() {
                if !referenced.contains(&event.hash) {
                    return Err(Error::integrity(format!(
                        "audit event at index {index} is unreachable (trail forked or truncated)"
                    )));
                }
            }
            if referenced.contains(&last.hash) {
                return Err(Error::integrity(
                    "audit trail has no single tip (an event was appended past its end)".to_owned(),
                ));
            }
        }
        Ok(())
    }
}
