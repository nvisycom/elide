//! A reviewer's inclusions and decisions, recorded on an entity's trail.
//!
//! An entity detection missed ([`Included`]), and the reviewer's decisions
//! about one ([`Manual`], by its [`ManualIntent`]).

use hipstr::HipStr;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::hash::AuditHasher;
use crate::entity::LabelRef;
use crate::modality::{Modality, ModalityLocation};
use crate::redaction::{Attribution, hash_opt};

/// A reviewer's inclusion: an entity at `location` that detection missed.
///
/// A false negative. It starts the entity's trail, never follows an origin, and
/// the entity is redacted like any detected one.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(bound = "M::Location: Serialize + for<'a> Deserialize<'a>")
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        bound = "M: schemars::JsonSchema, M::Location: schemars::JsonSchema",
        rename = "{M}Included"
    )
)]
pub struct Included<M: Modality> {
    /// The reviewer who included it.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub by: HipStr<'static>,
    /// The label the reviewer gave the entity.
    pub label: LabelRef,
    /// Where it sits.
    pub location: M::Location,
    /// Why it was included, when the reviewer said.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub attribution: Option<Attribution>,
}

impl<M: Modality> Included<M> {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 12;

    /// The reviewer `by`'s inclusion of `label` at `location`, with no reason
    /// given.
    pub fn new(
        by: impl Into<HipStr<'static>>,
        label: impl Into<LabelRef>,
        location: M::Location,
    ) -> Self {
        Self {
            by: by.into(),
            label: label.into(),
            location,
            attribution: None,
        }
    }

    /// Give the reason for the inclusion.
    #[must_use]
    pub fn because(mut self, attribution: impl Into<Attribution>) -> Self {
        self.attribution = Some(attribution.into());
        self
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.bytes(self.by.as_bytes());
        out.bytes(self.label.as_str().as_bytes());
        out.bytes(&self.location.hash());
        hash_opt(out, self.attribution.as_ref());
    }
}

/// A reviewer's decision to suppress, confirm, relabel, or relocate an entity.
///
/// Its provenance is a person's decision, not a recognizer's, so the trail
/// records who made it, what it set, and *why* (an [`Attribution`], when
/// supplied).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(bound = "M::Location: Serialize + for<'a> Deserialize<'a>")
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        bound = "M: schemars::JsonSchema, M::Location: schemars::JsonSchema",
        rename = "{M}Manual"
    )
)]
pub struct Manual<M: Modality> {
    /// The reviewer who made the decision.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub by: HipStr<'static>,
    /// Which decision this records, with the label it set when it set one. This
    /// is the authority on whether the entity is redacted,
    /// [`AuditLog::is_suppressed`] reads it, so there is no separate flag to
    /// keep in sync.
    ///
    /// [`AuditLog::is_suppressed`]: crate::audit::AuditLog::is_suppressed
    #[cfg_attr(feature = "serde", serde(flatten))]
    pub intent: ManualIntent,
    /// Where the decision applies, in modality-native coordinates: the
    /// entity's location after a relocation, or the region a verdict covered.
    pub location: M::Location,
    /// The reviewer's rationale, when supplied (e.g. a freeform `"false
    /// positive"`, or a cited authority). `None` for an unexplained override.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "The reviewer's rationale, when supplied (a freeform `\"false \
            positive\"`, or a cited authority). Absent or `null` for an unexplained \
            decision."
        )
    )]
    pub attribution: Option<Attribution>,
}

impl<M: Modality> Manual<M> {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 8;

    /// The reviewer `by`'s decision recording `intent` at `location`, with no
    /// rationale. Attach one with [`with_attribution`].
    ///
    /// [`with_attribution`]: Self::with_attribution
    pub fn new(
        by: impl Into<HipStr<'static>>,
        intent: ManualIntent,
        location: M::Location,
    ) -> Self {
        Self {
            by: by.into(),
            intent,
            location,
            attribution: None,
        }
    }

    /// Attach the reviewer's rationale [`Attribution`] for the override.
    #[must_use]
    pub fn with_attribution(mut self, attribution: impl Into<Attribution>) -> Self {
        self.attribution = Some(attribution.into());
        self
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.bytes(self.by.as_bytes());
        self.intent.hash_into(out);
        out.bytes(&self.location.hash());
        hash_opt(out, self.attribution.as_ref());
    }
}

/// Which reviewer decision a [`Manual`] event records, with what it set.
///
/// A verdict, [`Suppress`] a false positive or
/// [`Confirm`] a finding, or an amendment,
/// [`Relabel`] it or
/// [`Relocate`] it to the event's location. A miss a
/// reviewer adds is an [`Included`] event, which starts its entity.
///
/// [`Suppress`]: ManualIntent::Suppress
/// [`Confirm`]: ManualIntent::Confirm
/// [`Relabel`]: ManualIntent::Relabel
/// [`Relocate`]: ManualIntent::Relocate
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "intent", rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(tag = "intent", rename_all = "snake_case")
)]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "Which reviewer decision a `manual` event records, tagged by `intent`.\n\
        \n\
        A verdict, `suppress` a false positive or `confirm` a finding, or an \
        amendment, `relabel` it or `relocate` it to the event's location. A finding \
        a reviewer adds is an `included` event instead."
    )
)]
pub enum ManualIntent {
    /// A reviewer marked a detected entity to leave alone (a false positive).
    /// The redaction pass skips it, see [`AuditLog::is_suppressed`].
    ///
    /// [`AuditLog::is_suppressed`]: crate::audit::AuditLog::is_suppressed
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A reviewer marked a detected entity to leave alone (a false positive). \
            Redaction skips it."
        )
    )]
    Suppress,
    /// A reviewer gave the entity the label `label`.
    Relabel {
        /// The label the entity has from this event on.
        label: LabelRef,
    },
    /// A reviewer moved the entity to the event's location.
    Relocate,
    /// A reviewer confirmed a finding (a true positive): it is redacted, even
    /// after an earlier [`Suppress`].
    ///
    /// [`Suppress`]: Self::Suppress
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A reviewer confirmed a finding (a true positive): it is redacted, even \
            after an earlier `suppress`."
        )
    )]
    Confirm,
}

impl ManualIntent {
    /// This intent's discriminant byte, folded into the hash. Pinned so a
    /// reordered or inserted variant cannot silently change a recorded hash;
    /// append new variants with the next value. 0 is retired and never reused.
    const fn tag(&self) -> u8 {
        match self {
            Self::Suppress => 1,
            Self::Relabel { .. } => 2,
            Self::Relocate => 3,
            Self::Confirm => 4,
        }
    }

    fn hash_into(&self, out: &mut AuditHasher) {
        out.byte(self.tag());
        match self {
            Self::Relabel { label } => {
                out.bytes(label.as_str().as_bytes());
            }
            Self::Suppress | Self::Relocate | Self::Confirm => {}
        }
    }
}
