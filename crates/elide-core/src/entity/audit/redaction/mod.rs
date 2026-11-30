//! How an entity is redacted: the decision ([`Selected`]), which rule made
//! it ([`RuleMatch`]), and its execution ([`Redacted`]).

mod rule_match;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

pub use self::rule_match::RuleMatch;
use super::Attribution;
use super::attribution::hash_opt;
use super::hash::{AuditHash, AuditHasher};
use crate::modality::{Modality, ModalityLocation};
use crate::primitive::ComponentId;
use crate::redaction::LeakProfile;

/// The redaction *decision*: which operator was picked to hide the entity.
///
/// It is recorded before the operator is applied, so it can be reviewed (and
/// the entity edited) first.
///
/// It carries the whole decision: which operator, how much its output leaks,
/// which rule chose it, and the policy's rationale. The [`Redacted`] event that
/// applies it names this event by its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Selected {
    /// Identity (name + version) of the operator picked. Its *config* is not
    /// recorded; it lives in the policy that will run it, so apply re-resolves
    /// the configured operator rather than reading it here.
    pub operator: ComponentId,
    /// How much the operator's output leaks about the original.
    pub leak_profile: LeakProfile,
    /// Which selection rule chose this operator: the automatic "why" (matched a
    /// label, a tag, a predicate, or the fallback).
    pub matched_by: RuleMatch,
    /// The author-supplied policy rationale, when the matched rule carried an
    /// [`Attribution`]; `None` otherwise.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub attribution: Option<Attribution>,
}

impl Selected {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 9;

    /// A pick of `operator`, whose output leaks as `leak_profile`, chosen by the
    /// rule `matched_by`, with no policy attribution. Attach one with
    /// [`with_attribution`](Self::with_attribution).
    pub fn new(operator: ComponentId, leak_profile: LeakProfile, matched_by: RuleMatch) -> Self {
        Self {
            operator,
            leak_profile,
            matched_by,
            attribution: None,
        }
    }

    /// Attach the author-supplied policy [`Attribution`] the matched rule carried.
    #[must_use]
    pub fn with_attribution(mut self, attribution: impl Into<Attribution>) -> Self {
        self.attribution = Some(attribution.into());
        self
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.component(&self.operator);
        out.byte(self.leak_profile as u8);
        self.matched_by.hash_into(out);
        hash_opt(out, self.attribution.as_ref());
    }
}

/// The redaction *execution*: the entity was hidden as a [`Selected`] event
/// decided.
///
/// It records how much what the operator wrote leaks, and where it wrote.
///
/// It names that selection event by its hash, so which operator ran and why
/// are read from the decision itself, see [`AuditLog::applied_selection`]. Its
/// own leak profile is the treatment that ran, which can leak less than the
/// decision's when the operator has a fallback. [`AuditLog::verify`] checks the link names
/// an earlier selection event on the same trail. `location` is where the
/// operator wrote: the entity's location, with a mark resolved to the span it
/// covers.
///
/// [`AuditLog::applied_selection`]: crate::entity::audit::AuditLog::applied_selection
/// [`AuditLog::verify`]: crate::entity::audit::AuditLog::verify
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
        rename = "{M}Redacted"
    )
)]
pub struct Redacted<M: Modality> {
    /// The hash of the [`Selected`] event this redaction applied.
    pub selection: AuditHash,
    /// How much what the operator wrote leaks about the original.
    pub leak_profile: LeakProfile,
    /// Where the operator wrote.
    pub location: M::Location,
}

impl<M: Modality> Redacted<M> {
    /// This kind's discriminant byte, unique across all kinds.
    pub(crate) const TAG: u8 = 7;

    /// A redaction applying the [`Selected`] event whose hash is `selection`,
    /// which wrote at `location` what leaks as `leak_profile`.
    pub fn new(selection: AuditHash, leak_profile: LeakProfile, location: M::Location) -> Self {
        Self {
            selection,
            leak_profile,
            location,
        }
    }

    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        out.raw(self.selection.as_bytes());
        out.byte(self.leak_profile as u8);
        out.bytes(&self.location.hash());
    }
}
