//! [`AuditKind`]: the tagged union over the per-kind payload structs.
//!
//! It also defines how a kind folds into the tamper-evident hash.

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::super::detection::{
    Annotated, Calibrated, Contested, Dropped, Fused, Refined, Resolved,
};
use super::super::recognition::{Flagged, Model, Pattern};
use super::super::redaction::{Redacted, Selected};
use super::super::review::{Included, Manual};
use crate::audit::AuditHash;
use crate::modality::Modality;

/// What kind of [`AuditEvent`] happened, with its event-specific detail.
///
/// It also carries the rationale for why it happened.
///
/// A thin tagged union: each variant wraps one payload struct (e.g.
/// [`Redacted`], [`Selected`], [`Manual`]) that owns that kind's fields, its
/// docs, and how it folds into the audit hash. Match on a variant to reach its
/// payload:
///
/// ```
/// # use elide_core::audit::AuditKind;
/// # use elide_core::modality::text::Text;
/// # fn show(kind: &AuditKind<Text>) {
/// if let AuditKind::Redacted(redaction) = kind {
///     let _ = &redaction.selection;
/// }
/// # }
/// ```
///
/// `#[non_exhaustive]`: new event kinds can be added compatibly. The
/// recognition kinds ([`Pattern`], [`Model`]) carry the matched [`Location`];
/// the rest carry their own data.
///
/// [`AuditEvent`]: super::AuditEvent
/// [`Pattern`]: AuditKind::Pattern
/// [`Model`]: AuditKind::Model
/// [`Location`]: Modality::Location
#[derive(Debug, Clone, AuditHash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(
        tag = "kind",
        content = "detail",
        rename_all = "snake_case",
        bound = "M::Location: Serialize + for<'a> Deserialize<'a>"
    )
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        bound = "M: schemars::JsonSchema, M::Location: schemars::JsonSchema",
        rename = "{M}AuditKind"
    )
)]
#[non_exhaustive]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "What kind of event happened, tagged by `kind`, with its own detail.\n\
        \n\
        The recognition kinds, `pattern` and `model`, carry the matched location; \
        the others carry their own data. New kinds may be added."
    )
)]
pub enum AuditKind<M: Modality> {
    /// A pattern or dictionary recognizer matched here.
    #[audit_hash(tag = 0)]
    Pattern(Pattern<M>),
    /// A model / NER recognizer matched here.
    #[audit_hash(tag = 1)]
    Model(Model<M>),
    /// An item of hidden content its format labels (a document property, a
    /// comment, an author, a tracked deletion) was flagged here as a redaction
    /// subject.
    #[audit_hash(tag = 10)]
    Flagged(Flagged<M>),
    /// Several detections were fused into one entity.
    #[audit_hash(tag = 2)]
    Fused(Fused<M>),
    /// A competing detection of a different label over the same span was
    /// resolved against this (winning) entity.
    #[audit_hash(tag = 3)]
    Resolved(Resolved),
    /// A competing detection of a different label over the same span was left
    /// *unresolved*: both entities survive, flagged for a human to settle.
    #[audit_hash(tag = 4)]
    Contested(Contested),
    /// The entity's confidence was rescaled by a per-recognizer factor.
    #[audit_hash(tag = 5)]
    Calibrated(Calibrated),
    /// Detection left the entity out: a layer rejected it, or another entity
    /// superseded it.
    #[audit_hash(tag = 13)]
    Dropped(Dropped),
    /// A context keyword near the entity lifted its confidence.
    #[audit_hash(tag = 6)]
    Refined(Refined<M>),
    /// An operator hid the entity.
    #[audit_hash(tag = 7)]
    Redacted(Redacted<M>),
    /// An operator was *picked* to hide the entity, the redaction decision,
    /// recorded before it is applied so it can be reviewed first.
    #[audit_hash(tag = 9)]
    Selected(Selected),
    /// A reviewer included an entity detection missed.
    #[audit_hash(tag = 12)]
    Included(Included<M>),
    /// A reviewer's decision about an entity: a verdict on whether it is
    /// redacted, or an amendment of its label or location.
    #[audit_hash(tag = 8)]
    Manual(Manual<M>),
    /// Something became known about the entity besides a decision: where it
    /// sits in another coordinate space, where it matched in the text it was
    /// recognized in, its language, or its coreference cluster.
    #[audit_hash(tag = 11)]
    Annotated(Annotated<M>),
}

// Each payload converts into its `AuditKind` variant, so a built payload flows
// into `AuditEvent::new(confidence, payload.into())` without naming the
// variant.

impl<M: Modality> From<Pattern<M>> for AuditKind<M> {
    fn from(payload: Pattern<M>) -> Self {
        Self::Pattern(payload)
    }
}

impl<M: Modality> From<Model<M>> for AuditKind<M> {
    fn from(payload: Model<M>) -> Self {
        Self::Model(payload)
    }
}

impl<M: Modality> From<Flagged<M>> for AuditKind<M> {
    fn from(payload: Flagged<M>) -> Self {
        Self::Flagged(payload)
    }
}

impl<M: Modality> From<Fused<M>> for AuditKind<M> {
    fn from(payload: Fused<M>) -> Self {
        Self::Fused(payload)
    }
}

impl<M: Modality> From<Dropped> for AuditKind<M> {
    fn from(payload: Dropped) -> Self {
        Self::Dropped(payload)
    }
}

impl<M: Modality> From<Resolved> for AuditKind<M> {
    fn from(payload: Resolved) -> Self {
        Self::Resolved(payload)
    }
}

impl<M: Modality> From<Contested> for AuditKind<M> {
    fn from(payload: Contested) -> Self {
        Self::Contested(payload)
    }
}

impl<M: Modality> From<Calibrated> for AuditKind<M> {
    fn from(payload: Calibrated) -> Self {
        Self::Calibrated(payload)
    }
}

impl<M: Modality> From<Refined<M>> for AuditKind<M> {
    fn from(payload: Refined<M>) -> Self {
        Self::Refined(payload)
    }
}

impl<M: Modality> From<Redacted<M>> for AuditKind<M> {
    fn from(payload: Redacted<M>) -> Self {
        Self::Redacted(payload)
    }
}

impl<M: Modality> From<Selected> for AuditKind<M> {
    fn from(payload: Selected) -> Self {
        Self::Selected(payload)
    }
}

impl<M: Modality> From<Included<M>> for AuditKind<M> {
    fn from(payload: Included<M>) -> Self {
        Self::Included(payload)
    }
}

impl<M: Modality> From<Manual<M>> for AuditKind<M> {
    fn from(payload: Manual<M>) -> Self {
        Self::Manual(payload)
    }
}

impl<M: Modality> From<Annotated<M>> for AuditKind<M> {
    fn from(payload: Annotated<M>) -> Self {
        Self::Annotated(payload)
    }
}
