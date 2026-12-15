//! What an [`AuditLog`] says about its entity, read along its line.

use super::detection::Dropped;
use super::redaction::{Redacted, Selected};
use super::review::ManualIntent;
use super::{AuditEvent, AuditKind, AuditLog, Disclosure, Standing, Visibility};
use crate::modality::Modality;
use crate::primitive::Confidence;

impl<M: Modality> AuditLog<M> {
    /// Recognition events (pattern / model) that found this entity.
    pub fn recognizers(&self) -> impl Iterator<Item = &AuditEvent<M>> {
        self.events.iter().filter(|e| e.is_recognition())
    }

    /// The entity's current operator *pick*, if one was recorded: the
    /// [`Selected`] payload from the latest selection event on its [line].
    /// `None` when no operator was picked (e.g. a suppressed entity, or before
    /// the anonymizer's pick ran).
    ///
    /// This is the plan, which a later pick can change after a redaction; what
    /// a redaction applied is [`applied_selection`].
    ///
    /// [`Selected`]: crate::audit::redaction::Selected
    /// [line]: Self::line
    /// [`applied_selection`]: Self::applied_selection
    pub fn selection(&self) -> Option<&Selected> {
        self.selection_event().and_then(|e| match &e.kind {
            AuditKind::Selected(s) => Some(s),
            _ => None,
        })
    }

    /// The entity's most recent [`Selected`] event, whose [`hash`] a
    /// [`Redacted`] event applying it names.
    ///
    /// [`Selected`]: crate::audit::redaction::Selected
    /// [`Redacted`]: crate::audit::redaction::Redacted
    /// [`hash`]: AuditEvent::hash
    pub fn selection_event(&self) -> Option<&AuditEvent<M>> {
        self.line()
            .find(|e| matches!(e.kind, AuditKind::Selected(_)))
    }

    /// The entity's redaction, if one was recorded: the [`Redacted`] payload
    /// from the latest redaction event on its [line]. `None` when the entity
    /// was not redacted (e.g. suppressed, or not yet applied).
    ///
    /// [`Redacted`]: crate::audit::redaction::Redacted
    /// [line]: Self::line
    pub fn redaction(&self) -> Option<&Redacted<M>> {
        self.line().find_map(|e| match &e.kind {
            AuditKind::Redacted(r) => Some(r),
            _ => None,
        })
    }

    /// The [`Selected`] event that the entity's most recent [`Redacted`] event
    /// applied.
    ///
    /// It is found on the entity's [line] through the hash the redaction names:
    /// which operator ran, why, and how much its output leaks. `None` when the
    /// entity was not redacted, or when the named selection is not on the line
    /// (which [`verify`] reports).
    ///
    /// [`Selected`]: crate::audit::redaction::Selected
    /// [`Redacted`]: crate::audit::redaction::Redacted
    /// [`verify`]: Self::verify
    /// [line]: Self::line
    pub fn applied_selection(&self) -> Option<&Selected> {
        let redaction = self.redaction()?;
        self.line().find_map(|e| match &e.kind {
            AuditKind::Selected(s) if e.hash == redaction.selection => Some(s),
            _ => None,
        })
    }

    /// Whether an operator hid this entity, i.e. a [`Redacted`] event is on its
    /// [line].
    ///
    /// [`Redacted`]: crate::audit::redaction::Redacted
    /// [line]: Self::line
    pub fn is_redacted(&self) -> bool {
        self.redaction().is_some()
    }

    /// Whether this entity is hidden content its format flagged, i.e. a
    /// [`Flagged`] event is on its [line].
    ///
    /// [`Flagged`]: super::recognition::Flagged
    /// [line]: Self::line
    pub fn is_flagged(&self) -> bool {
        self.flagged().is_some()
    }

    /// The [`Flagged`] event on this entity's [line], if its format flagged
    /// it: the segment it covers, its class, and the stream that flagged it.
    ///
    /// [`Flagged`]: super::recognition::Flagged
    /// [line]: Self::line
    pub fn flagged(&self) -> Option<&super::recognition::Flagged<M>> {
        self.line().find_map(|e| match &e.kind {
            AuditKind::Flagged(flagged) => Some(flagged),
            _ => None,
        })
    }

    /// Whether redaction leaves this entity alone: its [standing] is a
    /// detection drop or a reviewer's suppression, not taken back by a
    /// confirmation since.
    ///
    /// The audit trail is the single source of truth: there is no separate flag
    /// to keep in sync.
    ///
    /// [standing]: Self::standing
    pub fn is_suppressed(&self) -> bool {
        self.standing().is_some_and(Standing::is_suppressed)
    }

    /// The latest decision on its [line] about whether this entity is redacted:
    /// a [`Dropped`] event, a [`ManualIntent::Suppress`], or a
    /// [`ManualIntent::Confirm`]. `None` when nothing decided it.
    ///
    /// [line]: Self::line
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

    /// Whether redaction's output hides this entity, and on what decision;
    /// `None` for one detection dropped, which was never a finding.
    ///
    /// A reviewer's suppression discloses it. Otherwise it is withheld when
    /// a redaction applied its current [`selection`] and that leaves less
    /// than the original exposed; a redaction of an earlier decision, which
    /// a later decision to keep it superseded, hides nothing. Else it is kept
    /// by its selection, or unmatched when it has none.
    ///
    /// [`selection`]: Self::selection
    pub fn visibility(&self) -> Option<Visibility<'_>> {
        match self.standing() {
            Some(Standing::Dropped) => return None,
            Some(Standing::Suppressed) => {
                return Some(Visibility::Disclosed(Disclosure::Suppressed));
            }
            Some(Standing::Confirmed) | None => {}
        }
        let picked = self.selection_event().and_then(|event| match &event.kind {
            AuditKind::Selected(selection) => Some((event.hash(), selection)),
            _ => None,
        });
        let Some((picked, selection)) = picked else {
            return Some(Visibility::Disclosed(Disclosure::Unmatched));
        };
        Some(match self.redaction() {
            Some(redaction)
                if redaction.selection == picked && redaction.leak_profile.withholds() =>
            {
                Visibility::Withheld {
                    selection,
                    leak_profile: redaction.leak_profile,
                }
            }
            _ => Visibility::Disclosed(Disclosure::Kept(selection)),
        })
    }

    /// Why detection left this entity out, when it did: the [`Dropped`] event
    /// on its [line]. A reviewer's later confirmation does not erase it, see
    /// [`is_suppressed`].
    ///
    /// [line]: Self::line
    /// [`is_suppressed`]: Self::is_suppressed
    pub fn dropped(&self) -> Option<&Dropped> {
        self.line().find_map(|e| match &e.kind {
            AuditKind::Dropped(dropped) => Some(dropped),
            _ => None,
        })
    }

    /// The latest reviewer verdict on this entity's [line]: a [`Suppress`] or a
    /// [`Confirm`], or `None` if no reviewer has given one. An include, a
    /// relabel or a relocation decides nothing about redaction and is skipped.
    ///
    /// [`Suppress`]: crate::audit::review::ManualIntent::Suppress
    /// [`Confirm`]: crate::audit::review::ManualIntent::Confirm
    /// [line]: Self::line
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
    /// [`Selected`]: crate::audit::redaction::Selected
    /// [`Redacted`]: crate::audit::redaction::Redacted
    pub fn position(&self, mut predicate: impl FnMut(&AuditKind<M>) -> bool) -> Option<usize> {
        self.events.iter().position(|e| predicate(&e.kind))
    }

    /// Confidence after the most recent event: the entity's effective
    /// confidence.
    pub fn final_confidence(&self) -> Option<Confidence> {
        self.events.last().map(|e| e.confidence)
    }
}
