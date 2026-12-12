//! [`AuditLog`]: the trail itself, how it is recorded, and the entity's line
//! through it.

use std::iter;

#[cfg(feature = "serde")]
use serde::de::Error as _;
#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize};

use super::{AuditDigest, AuditEvent, AuditHash, AuditHasher};
use crate::modality::Modality;

/// An [`Entity`]'s full audit trail, as a tamper-evident DAG of events.
///
/// It holds every [`AuditEvent`] in the entity's life.
///
/// Where Presidio keeps a shallow, optional, per-stage explanation that is
/// stripped by default, an `AuditLog` is always present and records the
/// entity's *entire* life: each recognizer that found it, the fusion that
/// joined them, any confidence calibration, and the redaction that hid it.
/// Nothing is collapsed: every recognizer keeps its own recognition event with
/// its location and score.
///
/// The events form a **directed acyclic graph**, not a flat list. A recognizer
/// records an origin event (no parents); each later step links to the event it
/// follows; and a [fusion] links to *several* parents at once: the heads of the
/// trails it combines. This is the true shape of a deduplicated entity: two
/// recognizers are siblings, then a fusion joins them. The events are stored in
/// the order they were recorded, which is a topological order of the DAG (a
/// parent is always recorded before its children).
///
/// Two chains ride the DAG's edges:
///
/// - a **confidence chain**, where each event's [`confidence`] is the entity's
///   effective score after it; the score flowing *in* is its parents'
///   confidence, so [`final_confidence`] and the full history are recoverable;
/// - a **hash chain**, where each event's [`hash`] folds its payload together
///   with its parents' hashes, so editing an event breaks the hash of every
///   event downstream of it. [`verify`] walks the DAG and reports the first
///   break, a hash that does not hold or a parent missing or recorded after its
///   child.
///
/// [`Entity`]: crate::entity::Entity
/// [`confidence`]: AuditEvent::confidence
/// [`hash`]: AuditEvent::hash
/// [`final_confidence`]: Self::final_confidence
/// [`verify`]: Self::verify
/// [fusion]: crate::entity::Entity::fuse
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize))]
#[cfg_attr(
    feature = "serde",
    serde(
        transparent,
        bound = "M::Location: Serialize + for<'a> Deserialize<'a>"
    )
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        transparent,
        bound = "M: schemars::JsonSchema, M::Location: schemars::JsonSchema",
        rename = "{M}AuditLog"
    )
)]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "An entity's full audit trail: every event in its life, as a tamper-evident \
        graph.\n\
        \n\
        It records each recognizer that found the entity, the fusion that joined \
        them, any confidence calibration, and the redaction that hid it. Nothing is \
        collapsed: every recognizer keeps its own event with its location and score.\n\
        \n\
        The events form a directed acyclic graph, stored in the order they were \
        recorded (a parent always before its children). Each event's `confidence` is \
        the entity's score after it, and each event's `hash` covers its payload and \
        its parents' hashes, so altering an event breaks the hash of every event \
        descended from it, and an event whose parents are missing or out of order \
        fails verification."
    )
)]
pub struct AuditLog<M: Modality> {
    /// Events in the order they were recorded (a topological order of the DAG).
    pub(super) events: Vec<AuditEvent<M>>,
}

/// A trail deserializes only once it [verifies]: a loaded trail whose hashes or
/// links do not hold (an event altered, an event cut below its tip, an event
/// appended past it) is rejected as it is read, so no caller can act on one
/// without checking it. A trail cut back to an earlier tip is intact in its own
/// right and reads back; only a tip or report digest held elsewhere tells it
/// apart.
///
/// [verifies]: AuditLog::verify
#[cfg(feature = "serde")]
impl<'de, M> Deserialize<'de> for AuditLog<M>
where
    M: Modality,
    M::Location: Serialize + for<'a> Deserialize<'a>,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let log = Self {
            events: Vec::deserialize(deserializer)?,
        };
        log.verify().map_err(D::Error::custom)?;
        Ok(log)
    }
}

/// Digested as its [tip], whose hash covers every event on the trail.
///
/// [tip]: AuditLog::tip
impl<M: Modality> AuditHash for AuditLog<M> {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.tip());
    }
}

impl<M: Modality> AuditLog<M> {
    /// The recorded events, in order.
    pub fn events(&self) -> &[AuditEvent<M>] {
        &self.events
    }

    /// The hash of the trail's last event, which every earlier event's hash is
    /// folded into, or [`GENESIS`] for an empty trail.
    ///
    /// [`GENESIS`]: AuditDigest::GENESIS
    pub fn tip(&self) -> AuditDigest {
        self.events
            .last()
            .map_or(AuditDigest::GENESIS, AuditEvent::hash)
    }

    /// The number of events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether the log has no events.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Move another trail's events into this log, preserving their hashes.
    ///
    /// Used by a fusion step before [`record_fusion`]: the absorbed events keep
    /// their own parent links (they are self-contained sub-DAGs), and the
    /// fusion event then names both trails' heads as its parents.
    ///
    /// [`record_fusion`]: Self::record_fusion
    pub(crate) fn absorb(&mut self, events: impl IntoIterator<Item = AuditEvent<M>>) {
        self.events.extend(events);
    }

    /// The entity's own line through the trail: its events from its tip back to
    /// its origin, following each event's first parent.
    ///
    /// A [fusion] names the fused entity's own tip as its first parent and the
    /// absorbed trails' tips after it, so the line passes through the entity's
    /// own history and none of theirs. What the entity is (its label, location,
    /// suppression, operator, redaction) is read along this line; the absorbed
    /// events stay on the trail as provenance. The line is fixed by the hashes,
    /// not by the order events are stored in.
    ///
    /// [fusion]: crate::entity::Entity::fuse
    pub fn line(&self) -> impl Iterator<Item = &AuditEvent<M>> {
        self.ancestry(self.events.len().checked_sub(1))
    }

    /// The event at `index` and its first-parent ancestors, back to the origin
    /// it descends from.
    pub(super) fn ancestry(&self, index: Option<usize>) -> impl Iterator<Item = &AuditEvent<M>> {
        iter::successors(index, |&index| self.first_parent(index)).map(|index| &self.events[index])
    }

    /// The index of the first parent of the event at `index`, or `None` for an
    /// origin. Every walk along a line takes this step.
    pub(crate) fn first_parent(&self, index: usize) -> Option<usize> {
        let parent = self.events[index].parents.first()?;
        // A parent is always recorded before its child, so each step searches
        // only below the event it starts from, and a whole walk reads each
        // event at most once.
        self.events[..index]
            .iter()
            .rposition(|earlier| earlier.hash == *parent)
    }

    /// Record `event` as following the current head of the trail.
    ///
    /// It links to the last recorded event (or nothing, for the first event),
    /// and its hash is computed over its payload and that parent.
    pub(crate) fn record(&mut self, mut event: AuditEvent<M>) {
        event.parents = match self.events.last() {
            Some(head) => vec![head.hash],
            None => Vec::new(),
        };
        event.hash = event.digest();
        self.events.push(event);
    }

    /// Record a fusion `event` that follows several parents at once.
    ///
    /// The parents are named by their hashes: the heads of the trails being
    /// combined.
    ///
    /// The parents' own events must already have been [absorbed] into this log;
    /// their hashes are unchanged, so no earlier event is re-linked. This is
    /// what a fusion step records to join two trails without imposing a false
    /// linear order between them.
    ///
    /// [absorbed]: Self::absorb
    pub(crate) fn record_fusion(
        &mut self,
        mut event: AuditEvent<M>,
        parents: impl Into<Vec<AuditDigest>>,
    ) {
        event.parents = parents.into();
        event.hash = event.digest();
        self.events.push(event);
    }
}

impl<M: Modality> Default for AuditLog<M> {
    fn default() -> Self {
        Self { events: Vec::new() }
    }
}
