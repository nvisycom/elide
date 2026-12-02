//! [`EntityView`]: an [`Entity`] read without naming its modality.

use uuid::Uuid;

use super::{Entity, LabelRef};
use crate::audit::AuditEventView;
use crate::modality::Modality;
use crate::primitive::Confidence;

/// An [`Entity`] read without naming its modality: its id, label,
/// confidence, whether redaction leaves it alone, and its audit trail's
/// events. Its location, which depends on the modality, is left out; read it
/// from the typed entity.
#[derive(Debug, Clone)]
pub struct EntityView<'a> {
    id: Uuid,
    label: &'a LabelRef,
    confidence: Confidence,
    suppressed: bool,
    events: Vec<AuditEventView<'a>>,
}

impl<M: Modality> Entity<M> {
    /// This entity read without naming its modality.
    #[must_use]
    pub fn view(&self) -> EntityView<'_> {
        EntityView {
            id: self.id(),
            label: self.label(),
            confidence: self.confidence(),
            suppressed: self.is_suppressed(),
            events: self
                .audit()
                .events()
                .iter()
                .map(|event| event.view())
                .collect(),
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

    /// Whether redaction leaves the entity alone, as
    /// [`Entity::is_suppressed`] reads it.
    #[must_use]
    pub fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    /// The events of the entity's audit trail, in the order they were
    /// recorded.
    #[must_use]
    pub fn events(&self) -> &[AuditEventView<'a>] {
        &self.events
    }
}
