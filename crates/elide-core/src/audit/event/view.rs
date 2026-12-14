//! [`AuditEventView`]: an [`AuditEvent`] read without naming its modality.
//!
//! Also the [`AuditKindTag`] of an event's kind.

use jiff::Timestamp;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::{Actor, AuditEvent, AuditKind};
use crate::audit::AuditDigest;
use crate::audit::review::{Manual, ManualIntent};
use crate::entity::LabelRef;
use crate::modality::Modality;
use crate::primitive::Confidence;
use crate::redaction::Attribution;

/// Which [`AuditKind`] an event is, without its detail, by the tag it is under.
///
/// The tag is what its kind is written under (`"manual"`, `"included"`), and
/// what a reader that does not name the modality matches on.
///
/// One variant per kind, so a kind added to [`AuditKind`] is added here too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[non_exhaustive]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The kind of an audit event, by the tag it is written under, without its \
        detail."
    )
)]
pub enum AuditKindTag {
    /// A pattern or dictionary recognizer matched: [`AuditKind::Pattern`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "A pattern or dictionary recognizer matched.")
    )]
    Pattern,
    /// A model recognizer matched: [`AuditKind::Model`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "A model recognizer matched.")
    )]
    Model,
    /// An item of hidden content its format labels was flagged as a redaction
    /// subject: [`AuditKind::Flagged`].
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "An item of hidden content its format labels was flagged as a redaction \
            subject."
        )
    )]
    Flagged,
    /// Several detections were fused into one entity: [`AuditKind::Fused`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "Several detections were fused into one entity.")
    )]
    Fused,
    /// A competing detection of another label over the same span was resolved
    /// in this entity's favor: [`AuditKind::Resolved`].
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A competing detection of another label over the same span was resolved \
            in this entity's favor."
        )
    )]
    Resolved,
    /// A competing detection of another label over the same span was left
    /// unresolved, for a person to settle: [`AuditKind::Contested`].
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A competing detection of another label over the same span was left \
            unresolved, for a person to settle."
        )
    )]
    Contested,
    /// The entity's confidence was rescaled by a per-recognizer factor:
    /// [`AuditKind::Calibrated`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "The entity's confidence was rescaled by a per-recognizer factor.")
    )]
    Calibrated,
    /// Detection left the entity out: [`AuditKind::Dropped`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "Detection left the entity out.")
    )]
    Dropped,
    /// A context keyword near the entity raised its confidence:
    /// [`AuditKind::Refined`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "A context keyword near the entity raised its confidence.")
    )]
    Refined,
    /// An operator hid the entity: [`AuditKind::Redacted`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "An operator hid the entity.")
    )]
    Redacted,
    /// An operator was picked to hide the entity: [`AuditKind::Selected`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "An operator was picked to hide the entity.")
    )]
    Selected,
    /// A reviewer included an entity detection missed: [`AuditKind::Included`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "A reviewer included an entity detection missed.")
    )]
    Included,
    /// A reviewer decided about the entity: [`AuditKind::Manual`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "A reviewer decided about the entity.")
    )]
    Manual,
    /// Something became known about the entity besides a decision:
    /// [`AuditKind::Annotated`].
    #[cfg_attr(
        feature = "schema",
        schemars(description = "Something became known about the entity besides a decision.")
    )]
    Annotated,
}

impl<M: Modality> AuditKind<M> {
    /// Which kind of event this is, without its detail.
    #[must_use]
    pub fn tag(&self) -> AuditKindTag {
        match self {
            Self::Pattern(_) => AuditKindTag::Pattern,
            Self::Model(_) => AuditKindTag::Model,
            Self::Flagged(_) => AuditKindTag::Flagged,
            Self::Fused(_) => AuditKindTag::Fused,
            Self::Resolved(_) => AuditKindTag::Resolved,
            Self::Contested(_) => AuditKindTag::Contested,
            Self::Calibrated(_) => AuditKindTag::Calibrated,
            Self::Dropped(_) => AuditKindTag::Dropped,
            Self::Refined(_) => AuditKindTag::Refined,
            Self::Redacted(_) => AuditKindTag::Redacted,
            Self::Selected(_) => AuditKindTag::Selected,
            Self::Included(_) => AuditKindTag::Included,
            Self::Manual(_) => AuditKindTag::Manual,
            Self::Annotated(_) => AuditKindTag::Annotated,
        }
    }

    /// The attribution the event carries: a reviewer's reason for an inclusion
    /// or a decision, or the policy rationale of the rule that selected an
    /// operator.
    #[must_use]
    pub fn attribution(&self) -> Option<&Attribution> {
        match self {
            Self::Included(included) => included.attribution.as_ref(),
            Self::Manual(manual) => manual.attribution.as_ref(),
            Self::Selected(selected) => selected.attribution.as_ref(),
            _ => None,
        }
    }
}

impl AuditKindTag {
    /// Whether an event of this kind is a detection: one that can start an
    /// entity, a recognition or a reviewer's inclusion, as an [`Origin`] is.
    ///
    /// A fused entity's trail holds one for each detection fused into it.
    ///
    /// [`Origin`]: crate::entity::Origin
    #[must_use]
    pub const fn is_detection(self) -> bool {
        matches!(
            self,
            Self::Pattern | Self::Model | Self::Flagged | Self::Included
        )
    }
}

/// An [`AuditEvent`] read without naming its modality, its locations left out.
///
/// It holds what kind the event is, who acted, what it named and matched by, a
/// reviewer's decision, the confidence after it, when it happened, and the
/// attribution it carries. Its locations depend on the modality; read them from
/// the typed event.
#[derive(Debug, Clone, Copy)]
pub struct AuditEventView<'a> {
    tag: AuditKindTag,
    actor: Option<Actor<'a>>,
    label: Option<&'a LabelRef>,
    matched_by: Option<&'a str>,
    intent: Option<&'a ManualIntent>,
    confidence: Confidence,
    timestamp: Timestamp,
    attribution: Option<&'a Attribution>,
    hash: AuditDigest,
}

impl<M: Modality> AuditEvent<M> {
    /// This event read without naming its modality.
    #[must_use]
    pub fn view(&self) -> AuditEventView<'_> {
        let (label, matched_by) = match &self.kind {
            AuditKind::Pattern(pattern) => (Some(&pattern.label), Some(&*pattern.rule.name)),
            AuditKind::Model(model) => (Some(&model.label), Some(&*model.model.name)),
            AuditKind::Flagged(flagged) => (Some(&flagged.label), None),
            AuditKind::Included(included) => (Some(&included.label), None),
            AuditKind::Manual(Manual {
                intent: ManualIntent::Relabel { label },
                ..
            }) => (Some(label), None),
            _ => (None, None),
        };
        let intent = match &self.kind {
            AuditKind::Manual(manual) => Some(&manual.intent),
            _ => None,
        };
        AuditEventView {
            tag: self.kind.tag(),
            actor: self.actor(),
            label,
            matched_by,
            intent,
            confidence: self.confidence,
            timestamp: self.timestamp,
            attribution: self.kind.attribution(),
            hash: self.hash,
        }
    }
}

impl<'a> AuditEventView<'a> {
    /// Which kind of event it is.
    #[must_use]
    pub fn tag(&self) -> AuditKindTag {
        self.tag
    }

    /// Who acted: a component, or a reviewer by the id they gave. `None` for an
    /// event no one acted in (an operator's application, an annotation).
    #[must_use]
    pub fn actor(&self) -> Option<Actor<'a>> {
        self.actor
    }

    /// The reviewer who acted, for a reviewer's inclusion or decision.
    #[must_use]
    pub fn reviewer(&self) -> Option<&'a str> {
        match self.actor {
            Some(Actor::Reviewer(by)) => Some(by),
            _ => None,
        }
    }

    /// The label the event names: the one a recognition found, an item was
    /// flagged as, a reviewer included, or a reviewer relabeled to.
    #[must_use]
    pub fn label(&self) -> Option<&'a LabelRef> {
        self.label
    }

    /// What matched, for a pattern or model recognition: the pattern's name
    /// (`ssn`), or the model's.
    #[must_use]
    pub fn matched_by(&self) -> Option<&'a str> {
        self.matched_by
    }

    /// A reviewer's decision, for a [`Manual`] event: suppress, confirm,
    /// relabel, or relocate.
    #[must_use]
    pub fn intent(&self) -> Option<&'a ManualIntent> {
        self.intent
    }

    /// The entity's confidence after the event.
    #[must_use]
    pub fn confidence(&self) -> Confidence {
        self.confidence
    }

    /// When the event happened (UTC).
    #[must_use]
    pub fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    /// The attribution the event carries, as [`AuditKind::attribution`] reads
    /// it.
    #[must_use]
    pub fn attribution(&self) -> Option<&'a Attribution> {
        self.attribution
    }

    /// The event's tamper-evident hash.
    #[must_use]
    pub fn hash(&self) -> AuditDigest {
        self.hash
    }
}
