//! [`EntityView`]: an [`Entity`] read without naming its modality.

use std::{fmt, iter};

use uuid::Uuid;

use super::{Entity, EntityCoRef, LabelRef};
use crate::audit::{AuditEventView, AuditLog, Visibility};
use crate::content::ContentClass;
use crate::modality::Modality;
use crate::primitive::Confidence;

/// An [`Entity`] read without naming its modality, its location left out.
///
/// It reads the entity's id, label, class, confidence, coreference, whether
/// detection dropped it and whether redaction leaves it alone, and its audit
/// trail's events, line, and detections. Its location depends on the modality;
/// read it from the typed entity.
///
/// It borrows the entity, so reading one allocates nothing: its events are read
/// as they are walked.
#[derive(Clone, Copy)]
pub struct EntityView<'a> {
    id: Uuid,
    label: &'a LabelRef,
    confidence: Confidence,
    coref: Option<&'a EntityCoRef>,
    dropped: bool,
    suppressed: bool,
    trail: &'a dyn Trail,
}

/// An audit trail of any modality, its events read without it.
trait Trail: Send + Sync {
    /// How many events it holds.
    fn len(&self) -> usize;
    /// The event at `index`, read without its modality.
    fn event(&self, index: usize) -> AuditEventView<'_>;
    /// The index of the first parent of the event at `index`.
    fn first_parent(&self, index: usize) -> Option<usize>;
    /// The class of hidden content the entity is, as [`Entity::class`]
    /// reads it.
    fn class(&self) -> Option<ContentClass>;
    /// Whether redaction's output hides the entity, as
    /// [`AuditLog::visibility`] reads it.
    fn visibility(&self) -> Option<Visibility<'_>>;
}

impl<M: Modality> Trail for AuditLog<M> {
    fn len(&self) -> usize {
        self.events().len()
    }

    fn event(&self, index: usize) -> AuditEventView<'_> {
        self.events()[index].view()
    }

    fn first_parent(&self, index: usize) -> Option<usize> {
        AuditLog::first_parent(self, index)
    }

    fn class(&self) -> Option<ContentClass> {
        self.flagged().map(|flagged| flagged.class)
    }

    fn visibility(&self) -> Option<Visibility<'_>> {
        AuditLog::visibility(self)
    }
}

impl<M: Modality> Entity<M> {
    /// This entity read without naming its modality.
    #[must_use]
    pub fn view(&self) -> EntityView<'_> {
        EntityView {
            id: self.id(),
            label: self.label(),
            confidence: self.confidence(),
            coref: self.coref(),
            dropped: self.is_dropped(),
            suppressed: self.is_suppressed(),
            trail: self.audit(),
        }
    }
}

impl<'a> EntityView<'a> {
    /// The entity's identity.
    #[must_use]
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// What kind of sensitive information the entity is.
    #[must_use]
    pub fn label(&self) -> &'a LabelRef {
        self.label
    }

    /// The class of hidden content the entity is, when its format flagged it,
    /// as [`Entity::class`] reads it.
    #[must_use]
    pub fn class(&self) -> Option<ContentClass> {
        self.trail.class()
    }

    /// The entity's confidence.
    #[must_use]
    pub fn confidence(&self) -> Confidence {
        self.confidence
    }

    /// The coreference cluster the entity is one mention of, if resolved.
    #[must_use]
    pub fn coref(&self) -> Option<&'a EntityCoRef> {
        self.coref
    }

    /// Whether detection left the entity out of its findings, as
    /// [`Entity::is_dropped`] reads it.
    #[must_use]
    pub fn is_dropped(&self) -> bool {
        self.dropped
    }

    /// Whether redaction leaves the entity alone, as [`Entity::is_suppressed`]
    /// reads it.
    #[must_use]
    pub fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    /// Whether redaction's output hides the entity, and on what decision, as
    /// [`AuditLog::visibility`] reads it; `None` for one detection dropped.
    #[must_use]
    pub fn visibility(&self) -> Option<Visibility<'a>> {
        self.trail.visibility()
    }

    /// The events of the entity's audit trail, in the order they were recorded.
    pub fn events(&self) -> impl ExactSizeIterator<Item = AuditEventView<'a>> + 'a {
        let trail = self.trail;
        (0..trail.len()).map(move |index| trail.event(index))
    }

    /// The events of the entity's trail that found it, in the order they were
    /// recorded: each recognition, flagged item, or reviewer's inclusion, as
    /// [`AuditKindTag::is_detection`] reads it. A fused entity has one for each
    /// detection fused into it.
    ///
    /// [`AuditKindTag::is_detection`]: crate::audit::AuditKindTag::is_detection
    pub fn detections(&self) -> impl Iterator<Item = AuditEventView<'a>> + 'a {
        self.events().filter(|event| event.tag().is_detection())
    }

    /// The events on the entity's line, newest first, as [`AuditLog::line`]
    /// walks them: what holds for the entity now (its current pick, its
    /// redaction) is the latest such event on its line, not on its whole trail.
    pub fn line(&self) -> impl Iterator<Item = AuditEventView<'a>> + 'a {
        let trail = self.trail;
        iter::successors(trail.len().checked_sub(1), move |&index| {
            trail.first_parent(index)
        })
        .map(move |index| trail.event(index))
    }
}

impl fmt::Debug for EntityView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntityView")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("class", &self.class())
            .field("confidence", &self.confidence)
            .field("coref", &self.coref)
            .field("dropped", &self.dropped)
            .field("suppressed", &self.suppressed)
            .field("events", &self.trail.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use crate::audit::detection::{Dropped, Fused};
    use crate::audit::recognition::Flagged;
    use crate::audit::redaction::{RuleMatch, Selected};
    use crate::audit::{AuditEvent, AuditKindTag};
    use crate::content::ContentClass;
    use crate::entity::Entity;
    use crate::modality::text::Text;
    use crate::primitive::{ComponentId, Confidence};
    use crate::redaction::LeakProfile;

    fn pick(entity: &mut Entity<Text>) {
        let selection = Selected::new(
            ComponentId::new("mask", "1"),
            LeakProfile::Partial,
            RuleMatch::Fallback,
        );
        entity.record(AuditEvent::new(Confidence::MAX, selection));
    }

    /// An entity fused with one whose operator was picked.
    fn fused_with_a_pick() -> Entity<Text> {
        let mut absorbed = Entity::fixture("NAME", 0..5);
        pick(&mut absorbed);
        let mut base = Entity::fixture("NAME", 0..5);
        let location = base.location().clone();
        base.fuse(
            &[absorbed],
            Fused::new(ComponentId::new("max", "1"), location),
            Confidence::MAX,
        );
        base
    }

    #[test]
    fn a_flagged_entity_reads_its_class() {
        let detected = Entity::fixture("NAME", 0..5);
        assert_eq!(detected.class(), None);
        assert_eq!(detected.view().class(), None);
        let flagged = Entity::<Text>::new(
            Confidence::MAX,
            Flagged::new(
                ComponentId::new("docx", "1"),
                "hidden:comment",
                detected.location().clone(),
                ContentClass::Comment,
            ),
        );
        assert_eq!(flagged.class(), Some(ContentClass::Comment));
        assert_eq!(flagged.view().class(), Some(ContentClass::Comment));
    }

    /// An absorbed trail's pick stays among the events but is not on the line,
    /// so it is not what the entity is picked for now.
    #[test]
    fn the_line_leaves_out_an_absorbed_pick() {
        let entity = fused_with_a_pick();
        let view = entity.view();

        assert!(view.events().any(|e| e.tag() == AuditKindTag::Selected));
        assert!(!view.line().any(|e| e.tag() == AuditKindTag::Selected));
        assert!(entity.audit().selection().is_none());
    }

    /// The view's line is the typed line, event for event.
    #[test]
    fn the_line_follows_the_typed_line() {
        let mut entity = fused_with_a_pick();
        pick(&mut entity);
        let view = entity.view();

        let line: Vec<_> = view.line().map(|e| e.hash()).collect();
        let typed: Vec<_> = entity.audit().line().map(AuditEvent::hash).collect();
        assert_eq!(line, typed);
        assert_eq!(line.len(), 3, "origin, fusion, pick");
        assert!(
            view.line()
                .next()
                .is_some_and(|e| e.tag() == AuditKindTag::Selected)
        );
    }

    /// A fused entity lists the detection of each entity fused into it, and
    /// nothing else on its trail.
    #[test]
    fn detections_list_each_fused_detection() {
        let entity = fused_with_a_pick();
        let detections: Vec<_> = entity.view().detections().collect();

        assert_eq!(detections.len(), 2);
        assert!(
            detections
                .iter()
                .all(|e| e.tag() == AuditKindTag::Pattern && e.matched_by().is_some())
        );
    }

    /// The view reads whether detection dropped the entity.
    #[test]
    fn the_view_reads_whether_detection_dropped_it() {
        let mut entity = Entity::<Text>::fixture("NAME", 0..5);
        assert!(!entity.view().is_dropped());
        entity.record(AuditEvent::new(
            Confidence::MAX,
            Dropped::rejected(ComponentId::new("threshold", "1")),
        ));
        assert!(entity.view().is_dropped());
    }
}
