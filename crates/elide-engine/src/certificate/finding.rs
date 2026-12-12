//! A finding as a certificate shows it: [`Withheld`] or [`Disclosed`], and
//! why.

use std::num::NonZeroU32;

use elide_core::audit::redaction::Selected;
use elide_core::audit::{AuditEvent, Standing};
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::Modality;
use elide_core::redaction::LeakProfile;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::PartId;

/// A finding's entity, label, part, and page, and nothing more.
///
/// It names no span or box, which would narrow down what was withheld.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct Finding {
    /// The entity's id, which names its trail in the applied report and ties
    /// together the entries about it.
    pub id: Uuid,
    /// The part the finding is in.
    pub part: PartId,
    /// The 1-based page, for a paged part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<NonZeroU32>,
    /// The finding's label.
    pub label: LabelRef,
}

/// A finding the output hides, and the operator that hid it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct Withheld {
    /// The finding.
    #[serde(flatten)]
    pub finding: Finding,
    /// The decision that hid it: the operator, the rule that chose it, and
    /// the policy's reason.
    pub selection: Selected,
    /// How much what was written in its place leaks. It can leak less than
    /// the selection's profile, when the operator's fallback did not run.
    pub leak_profile: LeakProfile,
}

/// A finding the output leaves visible, and why it was not hidden.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct Disclosed {
    /// The finding.
    #[serde(flatten)]
    pub finding: Finding,
    /// Why it is visible.
    pub why: Disclosure,
}

/// Why a finding is left visible: suppressed, kept, or unmatched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Disclosure {
    /// A reviewer marked it a false positive: its latest
    /// [suppression] among the certificate's
    /// [decisions] says who, why, and when.
    ///
    /// [suppression]: super::Action::Suppress
    /// [decisions]: super::Certificate::decisions
    Suppressed,
    /// The policy chose an operator that leaves it as it was, such as `Keep`.
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "The policy chose a treatment that leaves the finding as it was, such as \
            `keep`."
        )
    )]
    Kept {
        /// The policy's decision.
        selection: Selected,
    },
    /// No rule of the policy matched it.
    Unmatched,
}

/// Whether the output hides a finding, and on what decision.
pub(super) enum Visibility {
    Withheld(Selected, LeakProfile),
    Disclosed(Disclosure),
}

/// Whether the output hides `entity`, or `None` for one detection dropped,
/// which was never a finding.
pub(super) fn visibility<M: Modality>(entity: &Entity<M>) -> Option<Visibility> {
    let audit = entity.audit();
    match audit.standing() {
        Some(Standing::Dropped) => return None,
        Some(Standing::Suppressed) => return Some(Visibility::Disclosed(Disclosure::Suppressed)),
        Some(Standing::Confirmed) | None => {}
    }
    // Only a redaction of the current decision counts: a later decision to
    // keep the finding writes no redaction, so an earlier one stays on the
    // trail.
    if let Some(redaction) = audit.redaction()
        && redaction.leak_profile.withholds()
        && audit.selection_event().map(AuditEvent::hash) == Some(redaction.selection)
        && let Some(selection) = audit.selection()
    {
        return Some(Visibility::Withheld(
            selection.clone(),
            redaction.leak_profile,
        ));
    }
    Some(Visibility::Disclosed(match audit.selection() {
        Some(selection) => Disclosure::Kept {
            selection: selection.clone(),
        },
        None => Disclosure::Unmatched,
    }))
}

#[cfg(test)]
mod tests {
    use elide_core::audit::AuditEvent;
    use elide_core::audit::redaction::{Redacted, RuleMatch, Selected};
    use elide_core::modality::text::{Text, TextLocation};
    use elide_core::primitive::{ComponentId, Confidence};
    use elide_core::redaction::LeakProfile;

    use super::*;

    fn selected(operator: &str, leak_profile: LeakProfile) -> Selected {
        Selected::new(
            ComponentId::new(operator, "1"),
            leak_profile,
            RuleMatch::Fallback,
        )
    }

    /// An entity whose redaction a later decision to keep it superseded is
    /// left visible: only a redaction of the current decision withholds.
    #[test]
    fn a_redaction_of_a_superseded_decision_withholds_nothing() {
        let at = TextLocation::inline(0..4);
        let mut entity = Entity::<Text>::fixture_at("ssn", at.clone());
        entity.record(AuditEvent::new(
            Confidence::MAX,
            selected("remove", LeakProfile::Irrecoverable),
        ));
        let selection = entity.audit().selection_event().unwrap().hash();
        entity.record(AuditEvent::new(
            Confidence::MAX,
            Redacted::new(selection, LeakProfile::Irrecoverable, at),
        ));
        assert!(matches!(
            visibility(&entity),
            Some(Visibility::Withheld(_, LeakProfile::Irrecoverable))
        ));

        entity.record(AuditEvent::new(
            Confidence::MAX,
            selected("keep", LeakProfile::Exposed),
        ));
        assert!(matches!(
            visibility(&entity),
            Some(Visibility::Disclosed(Disclosure::Kept { .. }))
        ));
    }
}
