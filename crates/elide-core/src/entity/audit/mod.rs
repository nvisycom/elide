//! The per-entity [`AuditLog`]: a tamper-evident DAG of [`AuditEvent`]s.
//!
//! [`AuditLog`]: crate::entity::audit::AuditLog

mod attribution;
mod event;
mod hash;
mod rule_match;
mod standing;

use std::iter;

#[cfg(feature = "serde")]
use serde::de::Error as _;
#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize};

pub use self::attribution::{Attribution, CitedAttribution, FreeformAttribution};
pub use self::event::{
    Actor, Annotated, AuditEvent, AuditKind, Calibrated, Contested, Dropped, Flagged, Fused,
    Included, Manual, ManualIntent, Model, ModelId, Pattern, PatternRule, Redacted, Refined,
    Resolved, Selected,
};
pub use self::hash::AuditHash;
pub(crate) use self::hash::AuditHasher;
pub use self::rule_match::RuleMatch;
pub use self::standing::Standing;
use crate::modality::Modality;
use crate::primitive::Confidence;
use crate::{Error, Result};

/// An [`Entity`]'s full audit trail, as a tamper-evident DAG of events.
///
/// It holds every [`AuditEvent`] in the entity's life.
///
/// Where Presidio keeps a shallow, optional, per-stage explanation that is
/// stripped by default, an `AuditLog` is always present and records the
/// entity's *entire* life: each recognizer that found it, the fusion
/// that joined them, any confidence calibration, and the redaction that hid it.
/// Nothing is collapsed: every recognizer keeps its own recognition event with
/// its location and score.
///
/// The events form a **directed acyclic graph**, not a flat list. A recognizer
/// records a birth event (no parents); each later step links to the event it
/// follows; and a [fusion](crate::entity::Entity::fuse) links to *several* parents at
/// once: the heads of the trails it combines. This is the true shape of a
/// deduplicated entity: two recognizers are siblings, then a fusion joins them.
/// The events are stored in the order they were recorded, which is a
/// topological order of the DAG (a parent is always recorded before its
/// children).
///
/// Two chains ride the DAG's edges:
///
/// - a **confidence chain**, where each event's [`confidence`] is the entity's
///   effective score after it; the score flowing *in* is its parents'
///   confidence, so [`final_confidence`] and the full history are recoverable;
/// - a **hash chain**, where each event's [`hash`] folds its payload together
///   with its parents' hashes, so any edit, reorder, insertion, or deletion of
///   an earlier event breaks every event downstream. [`verify`] walks the DAG
///   and reports the first break.
///
/// [`Entity`]: crate::entity::Entity
/// [`confidence`]: AuditEvent::confidence
/// [`hash`]: AuditEvent::hash
/// [`final_confidence`]: Self::final_confidence
/// [`verify`]: Self::verify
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
pub struct AuditLog<M: Modality> {
    /// Events in the order they were recorded (a topological order of the DAG).
    events: Vec<AuditEvent<M>>,
}

/// A trail deserializes only once it [verifies](AuditLog::verify): a loaded
/// trail whose hashes or links do not hold (an event altered, an event cut
/// below its tip, an event appended past it) is rejected as it is read, so no
/// caller can act on one without checking it. A trail cut back to an earlier
/// tip is intact in its own right and reads back; only a tip or report
/// digest held elsewhere tells it apart.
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

impl<M: Modality> AuditLog<M> {
    /// The recorded events, in order.
    pub fn events(&self) -> &[AuditEvent<M>] {
        &self.events
    }

    /// The hash of the trail's last event, which every earlier event's hash
    /// is folded into, or [`GENESIS`](AuditHash::GENESIS) for an empty trail.
    pub fn tip(&self) -> AuditHash {
        self.events
            .last()
            .map_or(AuditHash::GENESIS, AuditEvent::hash)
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
    /// Used by a fusion step before [`record_fusion`](Self::record_fusion):
    /// the absorbed events keep their own parent links (they are self-contained
    /// sub-DAGs), and the fusion event then names both trails' heads as its
    /// parents.
    pub(crate) fn absorb(&mut self, events: impl IntoIterator<Item = AuditEvent<M>>) {
        self.events.extend(events);
    }

    /// The entity's own line through the trail: its events from its tip back
    /// to its birth, following each event's first parent.
    ///
    /// A [fusion](crate::entity::Entity::fuse) names the fused entity's own
    /// tip as its first parent and the absorbed trails' tips after it, so the
    /// line passes through the entity's own history and none of theirs. What
    /// the entity is (its label, location, suppression, operator, redaction)
    /// is read along this line; the absorbed events stay on the trail as
    /// provenance. The line is fixed by the hashes, not by the order events
    /// are stored in.
    pub fn line(&self) -> impl Iterator<Item = &AuditEvent<M>> {
        self.ancestry(self.events.len().checked_sub(1))
    }

    /// The event at `index` and its first-parent ancestors, back to the
    /// birth it descends from.
    fn ancestry(&self, index: Option<usize>) -> impl Iterator<Item = &AuditEvent<M>> {
        let mut next = index;
        iter::from_fn(move || {
            let index = next?;
            let event = &self.events[index];
            // A parent is always recorded before its child.
            next = event.parents.first().and_then(|parent| {
                self.events[..index]
                    .iter()
                    .rposition(|earlier| earlier.hash == *parent)
            });
            Some(event)
        })
    }

    /// Recognition events (pattern / model) that found this entity.
    pub fn recognizers(&self) -> impl Iterator<Item = &AuditEvent<M>> {
        self.events.iter().filter(|e| e.is_recognition())
    }

    /// The entity's current operator *pick*, if one was recorded: the
    /// [`Selected`] payload from the latest selection event on its
    /// [line](Self::line). `None` when no operator was picked (e.g. a
    /// suppressed entity, or before the anonymizer's pick ran).
    ///
    /// This is the plan, which a later pick can change after a redaction; what
    /// a redaction applied is [`applied_selection`](Self::applied_selection).
    ///
    /// [`Selected`]: crate::entity::audit::Selected
    pub fn selection(&self) -> Option<&Selected> {
        self.selection_event().and_then(|e| match &e.kind {
            AuditKind::Selected(s) => Some(s),
            _ => None,
        })
    }

    /// The entity's most recent [`Selected`] event, whose
    /// [`hash`](AuditEvent::hash) a [`Redacted`] event applying it names.
    ///
    /// [`Selected`]: crate::entity::audit::Selected
    /// [`Redacted`]: crate::entity::audit::Redacted
    pub fn selection_event(&self) -> Option<&AuditEvent<M>> {
        self.line()
            .find(|e| matches!(e.kind, AuditKind::Selected(_)))
    }

    /// The entity's redaction, if one was recorded: the [`Redacted`] payload
    /// from the latest redaction event on its [line](Self::line). `None` when
    /// the entity was not redacted (e.g. suppressed, or not yet applied).
    ///
    /// [`Redacted`]: crate::entity::audit::Redacted
    pub fn redaction(&self) -> Option<&Redacted<M>> {
        self.line().find_map(|e| match &e.kind {
            AuditKind::Redacted(r) => Some(r),
            _ => None,
        })
    }

    /// The [`Selected`] event that the entity's most recent [`Redacted`]
    /// event applied.
    ///
    /// It is found on the entity's [line](Self::line) through the hash the
    /// redaction names: which operator ran, why, and how much its output
    /// leaks. `None` when the entity was not redacted, or when the named
    /// selection is not on the line (which [`verify`] reports).
    ///
    /// [`Selected`]: crate::entity::audit::Selected
    /// [`Redacted`]: crate::entity::audit::Redacted
    /// [`verify`]: Self::verify
    pub fn applied_selection(&self) -> Option<&Selected> {
        let redaction = self.redaction()?;
        self.line().find_map(|e| match &e.kind {
            AuditKind::Selected(s) if e.hash == redaction.selection => Some(s),
            _ => None,
        })
    }

    /// Whether an operator hid this entity, i.e. a [`Redacted`] event is on
    /// its [line](Self::line).
    ///
    /// [`Redacted`]: crate::entity::audit::Redacted
    pub fn is_redacted(&self) -> bool {
        self.redaction().is_some()
    }

    /// Whether this entity is hidden content its format flagged, i.e. a
    /// [`Flagged`] event is on its [line](Self::line).
    pub fn is_flagged(&self) -> bool {
        self.line().any(|e| matches!(e.kind, AuditKind::Flagged(_)))
    }

    /// Whether redaction leaves this entity alone: its [standing](Self::standing)
    /// is a detection drop or a reviewer's suppression, not taken back by a
    /// confirmation since.
    ///
    /// The audit trail is the single source of truth: there is no separate
    /// flag to keep in sync.
    pub fn is_suppressed(&self) -> bool {
        self.standing().is_some_and(Standing::is_suppressed)
    }

    /// The latest decision on its [line](Self::line) about whether this entity
    /// is redacted: a [`Dropped`] event, a [`ManualIntent::Suppress`], or a
    /// [`ManualIntent::Confirm`]. `None` when nothing decided it.
    pub fn standing(&self) -> Option<Standing> {
        self.line().find_map(|e| match &e.kind {
            AuditKind::Dropped(_) => Some(Standing::Dropped),
            AuditKind::Manual(m) => match m.intent {
                ManualIntent::Suppress => Some(Standing::Suppressed),
                ManualIntent::Confirm => Some(Standing::Confirmed),
                ManualIntent::Relabel { .. } | ManualIntent::Relocate => None,
            },
            _ => None,
        })
    }

    /// Why detection left this entity out, when it did: the [`Dropped`] event
    /// on its [line](Self::line). A reviewer's later confirmation does not
    /// erase it, see [`is_suppressed`](Self::is_suppressed).
    pub fn dropped(&self) -> Option<&Dropped> {
        self.line().find_map(|e| match &e.kind {
            AuditKind::Dropped(dropped) => Some(dropped),
            _ => None,
        })
    }

    /// The latest reviewer verdict on this entity's [line](Self::line): a
    /// [`Suppress`] or a [`Confirm`], or `None` if no reviewer has given
    /// one. An include, a relabel or a relocation decides nothing about
    /// redaction and is skipped.
    ///
    /// [`Suppress`]: crate::entity::audit::ManualIntent::Suppress
    /// [`Confirm`]: crate::entity::audit::ManualIntent::Confirm
    pub fn verdict(&self) -> Option<&ManualIntent> {
        self.line().find_map(|e| match &e.kind {
            AuditKind::Manual(m)
                if matches!(m.intent, ManualIntent::Suppress | ManualIntent::Confirm) =>
            {
                Some(&m.intent)
            }
            _ => None,
        })
    }

    /// The index of the first event whose [`kind`] satisfies `predicate`, or
    /// `None` if none do, the audit-trail counterpart to
    /// [`Iterator::position`].
    ///
    /// Events are in the order they were recorded, so comparing two positions
    /// tells you which happened first (e.g. that a [`Selected`] pick was
    /// recorded before the [`Redacted`] event that applied it).
    ///
    /// [`kind`]: AuditEvent::kind
    /// [`Selected`]: crate::entity::audit::Selected
    /// [`Redacted`]: crate::entity::audit::Redacted
    pub fn position(&self, mut predicate: impl FnMut(&AuditKind<M>) -> bool) -> Option<usize> {
        self.events.iter().position(|e| predicate(&e.kind))
    }

    /// Confidence after the most recent event: the entity's effective
    /// confidence.
    pub fn final_confidence(&self) -> Option<Confidence> {
        self.events.last().map(|e| e.confidence)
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
    /// The parents' own events must already have been [absorbed](Self::absorb)
    /// into this log; their hashes are unchanged, so no earlier event is
    /// re-linked. This is what a fusion step records to join two trails
    /// without imposing a false linear order between them.
    pub(crate) fn record_fusion(
        &mut self,
        mut event: AuditEvent<M>,
        parents: impl Into<Vec<AuditHash>>,
    ) {
        event.parents = parents.into();
        event.hash = event.digest();
        self.events.push(event);
    }

    /// Verify the DAG: the trail is intact and pinned to a single tip.
    ///
    /// Checks, in one pass, that
    ///
    /// - every event's [`hash`](AuditEvent::hash) recomputes from its payload
    ///   and parents (no event was altered);
    /// - every parent an event names is the hash of an *earlier* event (no
    ///   dangling link, no forward reference, no reorder that moves a parent
    ///   after its child);
    /// - every [`Redacted`] event names a [`Selected`] event among its own
    ///   first-parent ancestors, the decision it applied, so a redaction never
    ///   applies a selection from a trail a fusion absorbed; and
    /// - the DAG has exactly **one sink** and it is the last event, while every
    ///   other event is some later event's parent: an appended tail event, an
    ///   inserted orphan (birth) event, or a deleted leaf below the tip leaves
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
    /// one held where its writer cannot change it: see
    /// `Report::digest` in `elide-engine`, which anchors a whole report.
    ///
    /// A trail deserializes only once it verifies.
    ///
    /// Returns `Ok(())` for an intact DAG (an empty log trivially passes), or an
    /// [`Error`] of kind [`ErrorKind::Integrity`](crate::ErrorKind::Integrity) naming the first break. This
    /// is the tamper check to run on a loaded trail.
    pub fn verify(&self) -> Result<()> {
        let mut seen: Vec<AuditHash> = Vec::with_capacity(self.events.len());
        // Which earlier events are named as a parent by some later event; the
        // events NOT in here at the end are the sinks.
        let mut referenced: Vec<AuditHash> = Vec::with_capacity(self.events.len());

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

impl<M: Modality> Default for AuditLog<M> {
    fn default() -> Self {
        Self { events: Vec::new() }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use uuid::Uuid;

    use super::*;
    use crate::entity::{EntityCoRef, LabelRef};
    use crate::modality::Hint;
    use crate::modality::text::{Text, TextLocation};
    use crate::primitive::ComponentId;
    use crate::redaction::{HiddenContentKind, LeakProfile};

    /// `event` stamped at the Unix epoch, so its hash is reproducible.
    fn fixed(mut event: AuditEvent<Text>) -> AuditEvent<Text> {
        event.timestamp = Timestamp::UNIX_EPOCH;
        event
    }

    /// One event of every kind, each with every optional field set, chained in
    /// a single trail.
    fn every_kind() -> AuditLog<Text> {
        let at = TextLocation::inline(3..9);
        let conf = Confidence::new(0.5).unwrap();
        let operator = ComponentId::new("mask", "1");
        let rival = Uuid::from_u128(7);
        let why = Attribution::cited("GDPR", "Art. 17").with_rationale("erasure");
        let events = [
            AuditEvent::new(
                conf,
                Pattern::new(
                    ComponentId::new("t", "1"),
                    "ssn",
                    at.clone(),
                    PatternRule {
                        name: "ssn".into(),
                        regex: Some(r"\d{3}".into()),
                        validator: Some("luhn".into()),
                    },
                )
                .with_recognized_range(3..9),
            ),
            AuditEvent::new(
                conf,
                Model::new(
                    ComponentId::new("t", "1"),
                    "ssn",
                    at.clone(),
                    ModelId {
                        name: "ner".into(),
                        version: Some("2".into()),
                    },
                )
                .with_recognized_range(3..9),
            ),
            AuditEvent::new(
                conf,
                Flagged::new(
                    ComponentId::new("t", "1"),
                    "author",
                    at.clone(),
                    HiddenContentKind::Collaboration,
                ),
            ),
            AuditEvent::new(conf, Fused::new(ComponentId::new("union", "1"), at.clone())),
            AuditEvent::new(
                conf,
                Resolved::new(
                    rival,
                    LabelRef::new("iban"),
                    conf,
                    ComponentId::new("longest", "1"),
                ),
            ),
            AuditEvent::new(
                conf,
                Contested::new(
                    rival,
                    LabelRef::new("iban"),
                    conf,
                    ComponentId::new("review", "1"),
                ),
            ),
            AuditEvent::new(
                conf,
                Calibrated::new(ComponentId::new("calibration", "1"), 0.5),
            ),
            AuditEvent::new(
                conf,
                Refined::new(ComponentId::new("context", "1"), "ssn")
                    .with_hint(Hint::new(TextLocation::inline(0..2)))
                    .with_location(TextLocation::inline(0..2)),
            ),
            AuditEvent::new(
                conf,
                Selected::new(
                    operator.clone(),
                    LeakProfile::Partial,
                    RuleMatch::Tag("pii".into()),
                )
                .with_attribution(why.clone()),
            ),
        ];
        let mut log = AuditLog::default();
        for event in events {
            log.record(fixed(event));
        }
        let selection = log.selection_event().unwrap().hash();
        log.record(fixed(AuditEvent::new(
            conf,
            Redacted::new(selection, LeakProfile::Partial, at.clone()),
        )));
        log.record(fixed(AuditEvent::new(
            conf,
            Included::new("reviewer", "ssn", at.clone()).because(why.clone()),
        )));
        let decisions = [
            ManualIntent::Relabel {
                label: LabelRef::new("iban"),
            },
            ManualIntent::Relocate,
            ManualIntent::Suppress,
            ManualIntent::Confirm,
        ];
        for intent in decisions {
            log.record(fixed(AuditEvent::new(
                conf,
                Manual::new("reviewer", intent, at.clone()).with_attribution(why.clone()),
            )));
        }
        log.record(fixed(AuditEvent::new(
            conf,
            Annotated::new()
                .with_location(TextLocation::inline(13..19))
                .with_recognized_range(3..9)
                .with_language("en".parse().unwrap())
                .with_coref(EntityCoRef::new("c1")),
        )));
        log.record(fixed(AuditEvent::new(
            conf,
            Dropped::superseded(ComponentId::new("structural", "1"), Uuid::from_u128(7)),
        )));
        log
    }

    /// Pins every kind's hash layout: a change to what an event folds into its
    /// hash, or to a discriminant it folds in, changes these digests and must be
    /// a deliberate format change.
    #[test]
    fn every_kind_hashes_to_its_pinned_digest() {
        let log = every_kind();
        assert!(log.verify().is_ok());
        let digests: Vec<String> = log.events().iter().map(|e| e.hash().to_string()).collect();
        assert_eq!(digests, PINNED);
    }

    /// The digests of [`every_kind`]'s events, in order.
    const PINNED: [&str; 17] = [
        "5364bbbf2978490c02cbc6e2523062b80ed647f8dc2da68c1eee3bb10653d199", // pattern
        "8a8a420e0372c5d17979a9980dc13833f90a59fb753fff1b73e105540450106e", // model
        "361b00d6edfdcd059aba830596bfe5664eb5b12b27332c0f7c693f798af6c7cb", // flagged
        "a8b947729254a5c549c9822c6f2afb7b82ae59d4d73f05eef58e5b20f5220325", // fused
        "4fce5993d05b0bfc7fed2467d0939b9217908ceacacc56ecb11ea999979f5f48", // resolved
        "b4113bebb3017512ed3d1c54c4b9acb84579146562b8231c1bad2da343a319ec", // contested
        "c329b980514479ea43c950bfaf9ea77bf6de78b66328f48390e01ad424b29e65", // calibrated
        "b592be88fecbacc023d89af9ee79c622dd40859156af0bb2c6e6686e150e9db1", // refined
        "bdf46e52a6464a89da992b840da73b135d1265e7e8e074d8450f41bd2ed4702f", // selected
        "35d407b62edadfbb4a5bdd79ab9964a0a71bfc4624f83a629ef83db23e01af20", // redacted
        "c1487343e94a33987e6392023691a3713d5e4f40540d14d7771c1f8528a7955d", // included
        "a252245c2c1eea7e36c7c2672e95e492d95348e7c3cc7a97fdd419057ac4bdbc", // relabel
        "383cd6e676465b3a15063c165856a6dc8a1ff997d3310f0b3177a1c15fb291de", // relocate
        "4f2eca9e7e825a2e06818fe6711991aa63349636a83d242f6f142af7a9427d0c", // suppress
        "49eed6aba9e2a41590ea9e3db8487b7e5afbeb011d9aacddb0f47bb3224497d1", // confirm
        "ffc730400d3ca72de1861987f3a79bfb376804f8853ba4baa44128172b2a4cce", // annotated
        "f4aa9dd68bc2589ce8abafbd2177581087440624b2ae2d51f85d328420aabf8a", // dropped
    ];

    /// Every event names who acted, typed to what can act there: a component
    /// for a recognition, a reconciliation, a drop, or a pick, a reviewer for
    /// an inclusion or a decision, and no one for an annotation or for a
    /// redaction, whose operator is its selection's.
    #[test]
    fn every_kind_names_its_actor() {
        let log = every_kind();
        let actors: Vec<_> = log
            .events()
            .iter()
            .map(|event| match event.actor() {
                Some(Actor::Component(id)) => format!("component {}", id.name),
                Some(Actor::Reviewer(by)) => format!("reviewer {by}"),
                None => "none".to_owned(),
            })
            .collect();
        assert_eq!(
            actors,
            [
                "component t",
                "component t",
                "component t",
                "component union",
                "component longest",
                "component review",
                "component calibration",
                "component context",
                "component mask",
                "none",
                "reviewer reviewer",
                "reviewer reviewer",
                "reviewer reviewer",
                "reviewer reviewer",
                "reviewer reviewer",
                "none",
                "component structural",
            ]
        );
    }

    /// Editing any recorded payload field breaks verification.
    #[test]
    fn editing_a_payload_field_breaks_verification() {
        let mut log = every_kind();
        let AuditKind::Selected(selection) = &mut log.events[8].kind else {
            panic!("the ninth event is the selection");
        };
        selection.leak_profile = LeakProfile::Irrecoverable;
        assert!(log.verify().is_err());
    }

    /// An intact trail reads back as written; one altered in transit, or with
    /// an event cut from its middle, does not read back at all.
    #[cfg(feature = "serde")]
    #[test]
    fn a_trail_deserializes_only_once_it_verifies() {
        let log = every_kind();
        let json = serde_json::to_value(&log).unwrap();
        let read: AuditLog<Text> = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(read.events().len(), log.events().len());

        let mut altered = json.clone();
        altered[0]["confidence"] = serde_json::json!(0.99);
        assert!(serde_json::from_value::<AuditLog<Text>>(altered).is_err());

        let mut cut = json;
        cut.as_array_mut().unwrap().remove(0);
        assert!(serde_json::from_value::<AuditLog<Text>>(cut).is_err());
    }

    /// A selection recorded after a redaction changes the plan, not what the
    /// redaction applied.
    #[test]
    fn a_later_pick_does_not_change_the_applied_selection() {
        let mut log = every_kind();
        let applied = log.applied_selection().cloned().unwrap();
        let conf = Confidence::new(0.5).unwrap();
        let replan = Selected::new(
            ComponentId::new("remove", "1"),
            LeakProfile::Irrecoverable,
            RuleMatch::Fallback,
        );
        log.record(AuditEvent::new(conf, replan.clone()));

        assert_eq!(log.selection(), Some(&replan));
        assert_eq!(log.applied_selection(), Some(&applied));
        assert!(log.verify().is_ok());
    }

    /// A redaction must name an earlier selection event: one naming any other
    /// event fails verification, even with every hash intact.
    #[test]
    fn a_redaction_naming_no_selection_breaks_verification() {
        let conf = Confidence::new(0.5).unwrap();
        let at = TextLocation::inline(0..2);
        let mut log = AuditLog::<Text>::default();
        log.record(AuditEvent::new(
            conf,
            Pattern::new(
                ComponentId::new("t", "1"),
                "ssn",
                at.clone(),
                PatternRule::default(),
            ),
        ));
        let detection = log.events()[0].hash();
        log.record(AuditEvent::new(
            conf,
            Redacted::new(detection, LeakProfile::Irrecoverable, at),
        ));

        assert!(log.applied_selection().is_none());
        assert!(log.verify().is_err());
    }

    /// A redaction can leak less than its selection promised (a fallback's
    /// safer side ran), never more.
    #[test]
    fn a_redaction_leakier_than_its_selection_breaks_verification() {
        let conf = Confidence::new(0.5).unwrap();
        let at = TextLocation::inline(0..2);
        let trail = |promised: LeakProfile, applied: LeakProfile| {
            let mut log = AuditLog::<Text>::default();
            log.record(AuditEvent::new(
                conf,
                Pattern::new(
                    ComponentId::new("t", "1"),
                    "ssn",
                    at.clone(),
                    PatternRule::default(),
                ),
            ));
            log.record(AuditEvent::new(
                conf,
                Selected::new(
                    ComponentId::new("clamp-or-else-keep", "1"),
                    promised,
                    RuleMatch::Fallback,
                ),
            ));
            let selection = log.selection_event().unwrap().hash();
            log.record(AuditEvent::new(
                conf,
                Redacted::new(selection, applied, at.clone()),
            ));
            log
        };

        assert!(
            trail(LeakProfile::Exposed, LeakProfile::Partial)
                .verify()
                .is_ok()
        );
        assert!(
            trail(LeakProfile::Partial, LeakProfile::Exposed)
                .verify()
                .is_err()
        );
    }
}
