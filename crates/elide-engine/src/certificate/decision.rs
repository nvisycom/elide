//! A reviewer's [`Decision`] as a certificate shows it, and the
//! [`Reviewer`]s behind them.

use elide_core::audit::AuditKind;
use elide_core::audit::recognition::{Flagged, Model, Pattern};
use elide_core::audit::review::{Included, Manual, ManualIntent};
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::Modality;
use elide_core::redaction::Attribution;
use jiff::Timestamp;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A reviewer's decision about one finding: what, by whom, and when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct Decision {
    /// The [id] of the finding, withheld or disclosed in
    /// the same certificate.
    ///
    /// [id]: super::Finding::id
    pub id: Uuid,
    /// The reviewer.
    pub by: String,
    /// What they decided.
    pub action: Action,
    /// Their reason, when they gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Attribution>,
    /// When they decided.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub at: Timestamp,
}

/// What a reviewer decided about a finding, such as to suppress it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Added a finding detection missed.
    Include,
    /// Marked a finding a false positive.
    Suppress,
    /// Marked a finding a true one.
    Confirm,
    /// Gave a finding another label.
    Relabel {
        /// The label it had.
        from: LabelRef,
        /// The label it was given.
        to: LabelRef,
    },
    /// Moved a finding.
    Relocate,
}

/// A reviewer: how many decisions they made, and when.
///
/// Read from a certificate's decisions by
/// [`Certificate::reviewers`].
///
/// [`Certificate::reviewers`]: super::Certificate::reviewers
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewer {
    /// The reviewer, as the deployment named them.
    pub by: String,
    /// How many decisions they made.
    pub decisions: usize,
    /// When they made their first.
    pub first: Timestamp,
    /// When they made their last.
    pub last: Timestamp,
}

/// Append each reviewer decision on `entity`'s line to `into`, oldest first.
pub(super) fn decisions<M: Modality>(entity: &Entity<M>, into: &mut Vec<Decision>) {
    let mut line: Vec<_> = entity.audit().line().collect();
    line.reverse();
    let mut label: Option<&LabelRef> = None;
    for event in line {
        let (by, action, reason) = match &event.kind {
            AuditKind::Pattern(Pattern { label: found, .. })
            | AuditKind::Model(Model { label: found, .. })
            | AuditKind::Flagged(Flagged { label: found, .. }) => {
                label = Some(found);
                continue;
            }
            AuditKind::Included(Included {
                by,
                label: found,
                attribution,
                ..
            }) => {
                label = Some(found);
                (by, Action::Include, attribution)
            }
            AuditKind::Manual(Manual {
                by,
                intent,
                attribution,
                ..
            }) => {
                let action = match intent {
                    ManualIntent::Suppress => Action::Suppress,
                    ManualIntent::Confirm => Action::Confirm,
                    ManualIntent::Relocate => Action::Relocate,
                    ManualIntent::Relabel { label: to } => {
                        let from = label.replace(to).unwrap_or(to);
                        Action::Relabel {
                            from: from.clone(),
                            to: to.clone(),
                        }
                    }
                };
                (by, action, attribution)
            }
            _ => continue,
        };
        into.push(Decision {
            id: entity.id(),
            by: by.to_string(),
            action,
            reason: reason.clone(),
            at: event.timestamp,
        });
    }
}
