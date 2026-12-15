//! [`Visibility`]: what redaction's output does with an entity.

use super::redaction::Selected;
use crate::redaction::LeakProfile;

/// What redaction's output does with an entity.
///
/// Read with [`AuditLog::visibility`]. Only a redaction of the entity's
/// current selection withholds it: a later decision to keep it writes no
/// redaction, so an earlier one stays on its trail without hiding anything.
///
/// [`AuditLog::visibility`]: crate::audit::AuditLog::visibility
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Visibility<'a> {
    /// The output hides it.
    Withheld {
        /// The decision that hid it: the operator, the rule that chose it,
        /// and the policy's reason.
        selection: &'a Selected,
        /// How much what was written in its place leaks. It can leak less
        /// than the selection's profile when the operator has a fallback:
        /// the selection declares the worst of either side, this what the
        /// side that ran wrote.
        leak_profile: LeakProfile,
    },
    /// The policy chose an operator that leaves it as it was, such as `Keep`.
    Kept {
        /// The decision that kept it.
        selection: &'a Selected,
    },
    /// A reviewer marked it a false positive.
    Suppressed,
    /// Detection left it out of its findings.
    Dropped,
    /// No operator was chosen for it: no rule matched it, or the report it is
    /// in was never applied.
    Unchosen,
}

impl Visibility<'_> {
    /// Whether the output hides the entity.
    #[must_use]
    pub const fn is_withheld(&self) -> bool {
        matches!(self, Self::Withheld { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditEvent;
    use crate::audit::detection::Dropped;
    use crate::audit::redaction::{Redacted, RuleMatch};
    use crate::audit::review::{Manual, ManualIntent};
    use crate::entity::Entity;
    use crate::modality::text::{Text, TextLocation};
    use crate::primitive::{ComponentId, Confidence};

    fn selected(operator: &str, leak_profile: LeakProfile) -> Selected {
        Selected::new(
            ComponentId::new(operator, "1"),
            leak_profile,
            RuleMatch::Fallback,
        )
    }

    fn entity() -> Entity<Text> {
        Entity::fixture_at("ssn", TextLocation::inline(0..4))
    }

    /// Record a pick of `operator`, then a redaction applying it.
    fn redact(entity: &mut Entity<Text>, operator: &str, leak_profile: LeakProfile) {
        entity.record(AuditEvent::new(
            Confidence::MAX,
            selected(operator, leak_profile),
        ));
        let selection = entity.audit().selection_event().unwrap().hash();
        let location = entity.location().clone();
        entity.record(AuditEvent::new(
            Confidence::MAX,
            Redacted::new(selection, leak_profile, location),
        ));
    }

    #[test]
    fn a_redacted_entity_is_withheld_on_its_selection() {
        let mut entity = entity();
        redact(&mut entity, "remove", LeakProfile::Irrecoverable);
        assert!(matches!(
            entity.audit().visibility(),
            Visibility::Withheld {
                leak_profile: LeakProfile::Irrecoverable,
                ..
            }
        ));
        assert_eq!(entity.view().visibility(), entity.audit().visibility());
    }

    /// Only a redaction of the current decision counts: a later decision to
    /// keep the entity writes no redaction, so the earlier one stays on its
    /// trail without hiding it.
    #[test]
    fn a_redaction_of_a_superseded_decision_withholds_nothing() {
        let mut entity = entity();
        redact(&mut entity, "remove", LeakProfile::Irrecoverable);
        entity.record(AuditEvent::new(
            Confidence::MAX,
            selected("keep", LeakProfile::Exposed),
        ));
        assert!(matches!(
            entity.audit().visibility(),
            Visibility::Kept { .. }
        ));
    }

    #[test]
    fn a_suppressed_entity_and_a_dropped_one_are_left_as_they_were() {
        let mut suppressed = entity();
        redact(&mut suppressed, "remove", LeakProfile::Irrecoverable);
        let location = suppressed.location().clone();
        suppressed.record(AuditEvent::new(
            Confidence::MAX,
            Manual::new("reviewer", ManualIntent::Suppress, location),
        ));
        assert_eq!(suppressed.audit().visibility(), Visibility::Suppressed);

        let mut dropped = entity();
        dropped.record(AuditEvent::new(
            Confidence::MAX,
            Dropped::rejected(ComponentId::new("threshold", "1")),
        ));
        assert_eq!(dropped.audit().visibility(), Visibility::Dropped);
    }

    #[test]
    fn an_entity_with_no_operator_chosen_is_unchosen() {
        assert_eq!(entity().audit().visibility(), Visibility::Unchosen);
    }
}
