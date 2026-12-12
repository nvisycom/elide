//! [`Edit`] and [`Change`]: one reviewer decision about one part of a report.

use elide_core::audit::AuditHash;
use elide_core::entity::LabelRef;
use elide_core::modality::Modality;
use elide_core::redaction::Attribution;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::policy::Decision;

/// One reviewer decision about one part of a report: what it changes, and why.
///
/// Who made it is named when the review is applied.
///
/// Built through a [`ReviewPart`], and applied by [`Orchestrator::review`],
/// which records it on the entities it touches: an include as the event that
/// starts its entity, every other edit as a `Manual` decision.
///
/// [`ReviewPart`]: super::ReviewPart
/// [`Orchestrator::review`]: crate::Orchestrator::review
#[derive(Debug, Clone, Serialize, Deserialize, AuditHash)]
#[serde(bound = "M::Location: Serialize + for<'a> Deserialize<'a>")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        bound = "M: schemars::JsonSchema, M::Location: schemars::JsonSchema",
        rename = "{M}Edit"
    )
)]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "One reviewer decision about one part of a report: what it changes, and why. \
        Applying the review records an include as the event that starts its entity, \
        and every other edit as a `manual` event."
    )
)]
pub struct Edit<M: Modality> {
    /// What the edit changes.
    #[serde(flatten)]
    pub change: Change<M>,
    /// Why the edit was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub because: Option<Attribution>,
}

/// What an [`Edit`] changes: include, suppress, confirm, relabel, or relocate.
///
/// An [`Include`] and a [`Confirm`] only add to what redaction hides: they
/// narrow nothing. The rest can leave content unredacted that would have been
/// hidden: a suppression, a relabel (another label may get a weaker operator),
/// and a relocation (a rule may choose its operator by where an entity sits).
/// The [`ReviewPolicy`] sees every edit, an include too, and can refuse any of
/// them: one that wants every edit attributed refuses an unattributed include
/// or confirmation.
///
/// [`Include`]: Self::Include
/// [`Confirm`]: Self::Confirm
/// [`ReviewPolicy`]: super::ReviewPolicy
#[derive(Debug, Clone, Serialize, Deserialize, AuditHash)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    bound = "M::Location: Serialize + for<'a> Deserialize<'a>"
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        tag = "op",
        rename_all = "snake_case",
        bound = "M: schemars::JsonSchema, M::Location: schemars::JsonSchema",
        rename = "{M}Change"
    )
)]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "What an edit changes: include, suppress, confirm, relabel, or relocate.\n\
        \n\
        An include or a confirm only adds to what redaction hides. The others can \
        leave content unredacted that would have been hidden: a suppression, a \
        relabel (another label may get a weaker operator), and a relocation (a rule \
        may choose its operator by where an entity sits). The review policy sees \
        every edit and can refuse any of them."
    )
)]
pub enum Change<M: Modality> {
    /// Add an entity of `label` at `location`, one detection missed, with the
    /// id `entity`, so later edits can address it.
    #[audit_hash(tag = 0)]
    Include {
        /// The new entity's id: one no entity of the report holds, in any part,
        /// and no other include of the review gives.
        entity: Uuid,
        /// The label of the entity.
        label: LabelRef,
        /// Where it sits.
        location: M::Location,
    },
    /// Leave the entity `entity` unredacted.
    #[audit_hash(tag = 1)]
    Suppress {
        /// The entity's id.
        entity: Uuid,
    },
    /// Redact the entity `entity`, a finding the reviewer confirms: it is
    /// redacted even after an earlier suppression.
    #[audit_hash(tag = 5)]
    Confirm {
        /// The entity's id.
        entity: Uuid,
    },
    /// Leave every entity `region` contains unredacted. An entity reaching
    /// outside it is kept, so nothing outside the region is spared.
    #[audit_hash(tag = 2)]
    SuppressWithin {
        /// The region whose entities are suppressed.
        region: M::Location,
    },
    /// Give the entity `entity` the label `label`.
    #[audit_hash(tag = 3)]
    Relabel {
        /// The entity's id.
        entity: Uuid,
        /// Its new label.
        label: LabelRef,
    },
    /// Move the entity `entity` to `location`.
    #[audit_hash(tag = 4)]
    Relocate {
        /// The entity's id.
        entity: Uuid,
        /// Its new location.
        location: M::Location,
    },
}

impl<M: Modality> Change<M> {
    /// What the change does, for the [`ReviewPolicy`].
    ///
    /// [`ReviewPolicy`]: super::ReviewPolicy
    pub(crate) fn decision(&self) -> Decision<'_> {
        match self {
            Self::Include { label, .. } => Decision::Include { label },
            Self::Suppress { .. } => Decision::Suppress,
            Self::SuppressWithin { .. } => Decision::SuppressWithin,
            Self::Confirm { .. } => Decision::Confirm,
            Self::Relabel { label, .. } => Decision::Relabel { label },
            Self::Relocate { .. } => Decision::Relocate,
        }
    }

    /// Whether the change can leave content unredacted that would have been
    /// hidden: every change but an include and a confirmation.
    pub(crate) fn can_narrow(&self) -> bool {
        !matches!(self, Self::Include { .. } | Self::Confirm { .. })
    }
}
