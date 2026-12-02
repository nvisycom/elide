//! [`EntityView`]: an [`Entity`] read without naming its modality.

use std::fmt;

use uuid::Uuid;

use super::{Entity, EntityCoRef, LabelRef};
use crate::audit::{AuditEventView, AuditLog};
use crate::modality::Modality;
use crate::primitive::Confidence;

/// An [`Entity`] read without naming its modality: its id, label,
/// confidence, coreference, whether redaction leaves it alone, and its audit
/// trail's events. Its location, which depends on the modality, is left out;
/// read it from the typed entity.
///
/// It borrows the entity, so reading one allocates nothing: its events are
/// read as they are walked.
#[derive(Clone, Copy)]
pub struct EntityView<'a> {
    id: Uuid,
    label: &'a LabelRef,
    confidence: Confidence,
    coref: Option<&'a EntityCoRef>,
    suppressed: bool,
    trail: &'a dyn Trail,
}

/// An audit trail of any modality, its events read without it.
trait Trail: Send + Sync {
    /// How many events it holds.
    fn len(&self) -> usize;
    /// The event at `index`, read without its modality.
    fn event(&self, index: usize) -> AuditEventView<'_>;
}

impl<M: Modality> Trail for AuditLog<M> {
    fn len(&self) -> usize {
        self.events().len()
    }

    fn event(&self, index: usize) -> AuditEventView<'_> {
        self.events()[index].view()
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

    /// Whether redaction leaves the entity alone, as
    /// [`Entity::is_suppressed`] reads it.
    #[must_use]
    pub fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    /// The events of the entity's audit trail, in the order they were
    /// recorded.
    pub fn events(&self) -> impl ExactSizeIterator<Item = AuditEventView<'a>> + 'a {
        let trail = self.trail;
        (0..trail.len()).map(move |index| trail.event(index))
    }
}

impl fmt::Debug for EntityView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntityView")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("confidence", &self.confidence)
            .field("coref", &self.coref)
            .field("suppressed", &self.suppressed)
            .field("events", &self.trail.len())
            .finish()
    }
}
