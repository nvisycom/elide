//! What detection did to an entity after it was found.
//!
//! Several detections fused ([`Fused`]), a competing label resolved or left
//! contested ([`Resolved`] / [`Contested`]), its confidence rescaled
//! ([`Calibrated`]) or lifted by context ([`Refined`]), what became known
//! about it ([`Annotated`]), and whether it was left out ([`Dropped`]).

use std::ops::Range;

use hipstr::HipStr;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::hash::AuditHasher;
use crate::entity::{Entity, EntityCoRef, LabelRef};
use crate::modality::{Hint, Modality, ModalityLocation};
use crate::primitive::{ComponentId, Confidence, LanguageTag};

/// Several detections of the same finding, fused into this one entity.
///
/// It is located at the span that covers them all.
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
        rename = "{M}Fused"
    )
)]
pub struct Fused<M: Modality> {
    /// The scoring that pooled their confidences.
    pub strategy: ComponentId,
    /// Where the fused entity sits: the union of the detections' locations.
    pub location: M::Location,
}

impl<M: Modality> Fused<M> {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 2;

    /// The `strategy` fused detections into one at `location`, the union of
    /// theirs.
    pub fn new(strategy: ComponentId, location: M::Location) -> Self {
        Self { strategy, location }
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.component(&self.strategy);
        out.bytes(&self.location.hash());
    }
}

/// A competing detection of a *different* label lost to this entity.
///
/// It covered the same span and was resolved against this (winning) entity.
/// The loser is kept beside it, its own trail holding a [`Dropped`] event
/// superseded by this entity, unless the analyzer discards what it drops.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Resolved {
    /// The id of the entity that lost arbitration. An analyzer that discards
    /// what it drops leaves this naming no entity.
    pub competing_id: Uuid,
    /// The label of the detection that lost arbitration.
    pub competing_label: LabelRef,
    /// The loser's confidence at resolution time.
    pub competing_confidence: Confidence,
    /// The reconciler that chose the winner.
    pub resolved_by: ComponentId,
}

impl Resolved {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 3;

    /// `loser` lost a cross-label arbitration to this entity, and the
    /// reconciler `resolved_by` chose the winner.
    pub fn new<M: Modality>(loser: &Entity<M>, resolved_by: ComponentId) -> Self {
        Self {
            competing_id: loser.id(),
            competing_label: loser.label().clone(),
            competing_confidence: loser.confidence(),
            resolved_by,
        }
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.raw(self.competing_id.as_bytes());
        out.bytes(self.competing_label.as_str().as_bytes());
        out.raw(&self.competing_confidence.get().to_le_bytes());
        out.component(&self.resolved_by);
    }
}

/// A competing detection of a different label was left *unresolved*.
///
/// It covered the same span; both entities survive, flagged for a human.
/// Recorded on each entity of the contested pair, naming the other.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Contested {
    /// The id of the competing entity. A fusion that absorbs it afterwards
    /// leaves this naming no entity.
    pub competing_id: Uuid,
    /// The label of the competing detection.
    pub competing_label: LabelRef,
    /// The competing detection's confidence.
    pub competing_confidence: Confidence,
    /// The reconciler that flagged the contest.
    pub flagged_by: ComponentId,
}

impl Contested {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 4;

    /// `rival` is the other side of an unresolved cross-label overlap, and
    /// the reconciler `flagged_by` flagged the contest.
    pub fn new<M: Modality>(rival: &Entity<M>, flagged_by: ComponentId) -> Self {
        Self {
            competing_id: rival.id(),
            competing_label: rival.label().clone(),
            competing_confidence: rival.confidence(),
            flagged_by,
        }
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.raw(self.competing_id.as_bytes());
        out.bytes(self.competing_label.as_str().as_bytes());
        out.raw(&self.competing_confidence.get().to_le_bytes());
        out.component(&self.flagged_by);
    }
}

/// Detection left this entity out: a layer rejected it, or another superseded
/// it.
///
/// The entity is kept, so the trail says why it is missing, but redaction
/// leaves it alone unless a reviewer confirms it, see
/// [`AuditLog::is_suppressed`].
///
/// [`AuditLog::is_suppressed`]: crate::audit::AuditLog::is_suppressed
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "Detection left this entity out: a layer rejected it, or another superseded \
        it.\n\
        \n\
        The entity is kept, so the trail says why it is missing, but redaction \
        leaves it alone unless a reviewer confirms it."
    )
)]
pub struct Dropped {
    /// The layer that dropped it.
    pub by: ComponentId,
    /// The entity that won over it, when it lost an overlap rather than being
    /// rejected outright.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub superseded_by: Option<Uuid>,
}

impl Dropped {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 13;

    /// A rejection by `by`: the entity was left out on its own account.
    pub fn rejected(by: ComponentId) -> Self {
        Self {
            by,
            superseded_by: None,
        }
    }

    /// A supersession by `by`: the entity `winner` was kept over it.
    pub fn superseded(by: ComponentId, winner: Uuid) -> Self {
        Self {
            by,
            superseded_by: Some(winner),
        }
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.component(&self.by);
        match self.superseded_by {
            Some(winner) => {
                out.byte(1);
                out.raw(winner.as_bytes());
            }
            None => {
                out.byte(0);
            }
        }
    }
}

/// The confidence was rescaled by the recognizer's calibration for the label.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Calibrated {
    /// The recognizer whose scores were rescaled.
    pub recognizer: ComponentId,
    /// Multiplier applied.
    pub factor: f64,
}

impl Calibrated {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 5;

    /// The `recognizer`'s score rescaled by `factor`.
    pub fn new(recognizer: ComponentId, factor: f64) -> Self {
        Self { recognizer, factor }
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.component(&self.recognizer);
        out.raw(&self.factor.to_bits().to_le_bytes());
    }
}

/// A context keyword near the entity lifted its confidence.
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
        rename = "{M}Refined"
    )
)]
pub struct Refined<M: Modality> {
    /// The recognizer whose context keyword fired.
    pub recognizer: ComponentId,
    /// Keyword that fired the boost.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub keyword: HipStr<'static>,
    /// The located [`Hint`] the keyword fired from, when the match came from an
    /// out-of-band hint (a column header, a key) rather than the in-text word
    /// window. `None` for an in-text-window match.
    ///
    /// [`Hint`]: crate::modality::Hint
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "The located hint the keyword fired from, when the match came from an \
            out-of-band hint (a column header, a key) rather than the words around \
            the entity. Absent or `null` for an in-text match."
        )
    )]
    pub hint: Option<Hint<M>>,
    /// Where the boosting keyword sits in the medium. For a hint match this
    /// mirrors the hint's own location; for an in-text-window match it is the
    /// keyword resolved through the modality's [`locate`]. `None` when the
    /// keyword's stream range could not be placed.
    ///
    /// [`locate`]: crate::modality::TextRecognizable::locate
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "Where the boosting keyword sits in the medium. For a hint match this is \
            the hint's own location. Absent or `null` when the keyword could not be \
            placed."
        )
    )]
    pub location: Option<M::Location>,
}

impl<M: Modality> Refined<M> {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 6;

    /// A refinement fired by the `recognizer`'s `keyword`, with no located
    /// hint or resolved location. Attach them with
    /// [`with_hint`] / [`with_location`].
    ///
    /// [`with_hint`]: Self::with_hint
    /// [`with_location`]: Self::with_location
    pub fn new(recognizer: ComponentId, keyword: impl Into<HipStr<'static>>) -> Self {
        Self {
            recognizer,
            keyword: keyword.into(),
            hint: None,
            location: None,
        }
    }

    /// Attach the located [`Hint`] the keyword fired from (an out-of-band match).
    ///
    /// [`Hint`]: crate::modality::Hint
    #[must_use]
    pub fn with_hint(mut self, hint: Hint<M>) -> Self {
        self.hint = Some(hint);
        self
    }

    /// Attach where the boosting keyword sits in the medium.
    #[must_use]
    pub fn with_location(mut self, location: M::Location) -> Self {
        self.location = Some(location);
        self
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.component(&self.recognizer);
        out.bytes(self.keyword.as_bytes());
        // The hint's location identifies where the keyword sits; its data
        // payload is auxiliary context and stays out of the hash.
        out.opt(self.hint.as_ref().map(|h| h.location.hash()).as_deref());
        out.opt(self.location.as_ref().map(|l| l.hash()).as_deref());
    }
}

/// Detail of an annotation: what became known about an entity, not a decision.
///
/// Each field that is set gives the entity that value; one left unset keeps
/// what the entity had. An annotation decides nothing about redaction: it
/// places the entity in another coordinate space for the same content (a
/// chunk's finding in its document, a reviewer's mark resolved to the span it
/// covers), shifts where it matched in the text it was recognized in, or
/// describes it (its language, its coreference cluster).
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
        rename = "{M}Annotated"
    )
)]
pub struct Annotated<M: Modality> {
    /// The entity's location in another coordinate space for the same
    /// content.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub location: Option<M::Location>,
    /// The byte range of the match in the text it was recognized in, shifted
    /// into another coordinate space for that text: a window's finding
    /// placed in the full text.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub recognized_range: Option<Range<usize>>,
    /// The language of the entity's surrounding text.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub language: Option<LanguageTag>,
    /// The coreference cluster the entity is one mention of.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub coref: Option<EntityCoRef>,
}

impl<M: Modality> Default for Annotated<M> {
    fn default() -> Self {
        Self {
            location: None,
            recognized_range: None,
            language: None,
            coref: None,
        }
    }
}

impl<M: Modality> Annotated<M> {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 11;

    /// An annotation setting nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the location.
    #[must_use]
    pub fn with_location(mut self, location: M::Location) -> Self {
        self.location = Some(location);
        self
    }

    /// Set the recognized range.
    #[must_use]
    pub fn with_recognized_range(mut self, range: Range<usize>) -> Self {
        self.recognized_range = Some(range);
        self
    }

    /// Set the language.
    #[must_use]
    pub fn with_language(mut self, language: LanguageTag) -> Self {
        self.language = Some(language);
        self
    }

    /// Set the coreference cluster.
    #[must_use]
    pub fn with_coref(mut self, coref: EntityCoRef) -> Self {
        self.coref = Some(coref);
        self
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.opt(
            self.location
                .as_ref()
                .map(ModalityLocation::hash)
                .as_deref(),
        );
        out.range(self.recognized_range.as_ref());
        out.opt(self.language.as_ref().map(|tag| tag.as_str().as_bytes()));
        out.opt(self.coref.as_ref().map(|coref| coref.as_str().as_bytes()));
    }
}
