//! [`Origin`]: what an [`Entity`] starts from.
//!
//! [`Entity`]: super::Entity

use crate::audit::AuditKind;
use crate::audit::recognition::{Flagged, Model, Pattern};
use crate::audit::review::Included;
use crate::modality::Modality;

/// What an [`Entity`] starts from: a recognition or a
/// reviewer's inclusion.
///
/// It is recorded as the first event of the entity's trail.
///
/// Each payload converts into one, so a caller passes a [`Pattern`],
/// [`Model`], [`Flagged`], or [`Included`] to
/// [`Entity::new`] as it is.
///
/// [`Entity`]: super::Entity
/// [`Entity::new`]: super::Entity::new
#[derive(Debug, Clone)]
pub enum Origin<M: Modality> {
    /// A pattern or dictionary recognizer matched.
    Pattern(Pattern<M>),
    /// A model or NER recognizer matched.
    Model(Model<M>),
    /// A format flagged an item of hidden content.
    Flagged(Flagged<M>),
    /// A reviewer included what detection missed.
    Included(Included<M>),
}

impl<M: Modality> Origin<M> {
    /// The audit kind recording it.
    pub(super) fn into_kind(self) -> AuditKind<M> {
        match self {
            Self::Pattern(p) => p.into(),
            Self::Model(m) => m.into(),
            Self::Flagged(f) => f.into(),
            Self::Included(i) => i.into(),
        }
    }
}

impl<M: Modality> From<Pattern<M>> for Origin<M> {
    fn from(pattern: Pattern<M>) -> Self {
        Self::Pattern(pattern)
    }
}

impl<M: Modality> From<Model<M>> for Origin<M> {
    fn from(model: Model<M>) -> Self {
        Self::Model(model)
    }
}

impl<M: Modality> From<Flagged<M>> for Origin<M> {
    fn from(flagged: Flagged<M>) -> Self {
        Self::Flagged(flagged)
    }
}

impl<M: Modality> From<Included<M>> for Origin<M> {
    fn from(include: Included<M>) -> Self {
        Self::Included(include)
    }
}
