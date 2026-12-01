//! What an applied report withheld from each document, and why.
//!
//! A [`Certificate`] is read from an [`AppliedReport`].
//!
//! A redaction certificate travels with a redacted document to whoever it is
//! handed to (a court, a records requester, a regulator) and shows what was
//! withheld, under which rule, and who reviewed it, without showing what was
//! withheld. Everything in it is read from the applied report's audit trails,
//! so it says only what the report can back. What only a deployment knows (the
//! policy's name, the files' hashes, who uploaded or released a document) is
//! the deployment's to add around it.
//!
//! [`AppliedReport`]: crate::report::AppliedReport

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use elide_core::audit::recognition::{Flagged, Model, Pattern};
use elide_core::audit::redaction::Selected;
use elide_core::audit::review::{Included, Manual, ManualIntent};
use elide_core::audit::{AuditEvent, AuditHash, AuditKind, Standing};
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::{Modality, ModalityLocation};
use elide_core::redaction::{Attribution, LeakProfile};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::PartId;
use crate::report::StrippedItem;

/// What an applied report withheld from each document, and why.
///
/// It holds none of the values withheld. Built by
/// [`AppliedReport::certificate`], it names the report it was read from by
/// [id](Self::report) and [digest](Self::digest), so it can be checked against
/// that report.
///
/// [`AppliedReport::certificate`]: crate::report::AppliedReport::certificate
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Certificate {
    /// The identity of the report the certificate was read from.
    pub report: Uuid,
    /// The [digest](crate::report::AppliedReport::digest) of that applied report.
    pub digest: AuditHash,
    /// Each document the report covers, by name.
    pub documents: Vec<Document>,
}

/// What one document withheld, what it left visible, and the review behind
/// both.
///
/// Its entries are ordered by part, then by where they sit in the part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Document {
    /// The document's name, the first segment of each of its parts' paths.
    pub name: String,
    /// When its last finding was redacted, or `None` when none was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub redacted_at: Option<Timestamp>,
    /// Each finding the output hides, with the operator that hid it.
    pub withheld: Vec<Withheld>,
    /// Each finding the output leaves visible, with why.
    pub disclosed: Vec<Disclosed>,
    /// Each decision a reviewer made about a finding, in the order made.
    pub decisions: Vec<Decision>,
    /// The hidden content stripped from the document.
    pub stripped: Vec<StrippedItem>,
}

impl Document {
    /// Each page with a withheld finding, in order, for a paged document.
    #[must_use]
    pub fn pages(&self) -> Vec<NonZeroU32> {
        let mut pages: Vec<_> = self
            .withheld
            .iter()
            .filter_map(|withheld| withheld.finding.page)
            .collect();
        pages.sort_unstable();
        pages.dedup();
        pages
    }

    /// Each reviewer behind the document's [decisions](Self::decisions), with
    /// how many they made and when, ordered by their first.
    #[must_use]
    pub fn reviewers(&self) -> Vec<Reviewer> {
        let mut reviewers: Vec<Reviewer> = Vec::new();
        for decision in &self.decisions {
            match reviewers
                .iter_mut()
                .find(|reviewer| reviewer.by == decision.by)
            {
                Some(reviewer) => {
                    reviewer.decisions += 1;
                    reviewer.first = reviewer.first.min(decision.at);
                    reviewer.last = reviewer.last.max(decision.at);
                }
                None => reviewers.push(Reviewer {
                    by: decision.by.clone(),
                    decisions: 1,
                    first: decision.at,
                    last: decision.at,
                }),
            }
        }
        reviewers.sort_by_key(|reviewer| reviewer.first);
        reviewers
    }
}

/// A finding as a certificate shows it: its entity, label, part, and page.
///
/// It names no span or box, which would narrow down what was withheld.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// A finding the output hides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// A finding the output leaves visible.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Disclosed {
    /// The finding.
    #[serde(flatten)]
    pub finding: Finding,
    /// Why it is visible.
    pub why: Disclosure,
}

/// Why a finding is visible in the output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Disclosure {
    /// A reviewer marked it a false positive: its latest
    /// [suppression](Action::Suppress) among the document's
    /// [decisions](Document::decisions) says who, why, and when.
    Suppressed,
    /// The policy chose an operator that leaves it as it was, such as `Keep`.
    Kept {
        /// The policy's decision.
        selection: Selected,
    },
    /// No rule of the policy matched it.
    Unmatched,
}

/// A reviewer's decision about one finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Decision {
    /// The [id](Finding::id) of the finding, withheld or disclosed in the same
    /// document.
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

/// What a reviewer decided about a finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// One reviewer of a document: how many decisions they made, and when.
///
/// Read from a document's decisions by [`Document::reviewers`].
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

/// The certificate's documents as they are filled in, by name.
#[derive(Default)]
pub(crate) struct Ledger(BTreeMap<String, Document>);

impl Ledger {
    /// The document `part` belongs to, created on first use.
    fn document(&mut self, part: &PartId) -> &mut Document {
        let name = part.segments().next().unwrap_or_default();
        self.0.entry(name.to_owned()).or_insert_with(|| Document {
            name: name.to_owned(),
            redacted_at: None,
            withheld: Vec::new(),
            disclosed: Vec::new(),
            decisions: Vec::new(),
            stripped: Vec::new(),
        })
    }

    /// Record the entities of `part`, in the order they sit in it.
    pub(crate) fn record<M: Modality>(&mut self, part: &PartId, entities: &[Entity<M>]) {
        let mut entities: Vec<&Entity<M>> = entities.iter().collect();
        entities.sort_by(|a, b| {
            a.location()
                .position_cmp(b.location())
                .then_with(|| a.id().cmp(&b.id()))
        });
        let document = self.document(part);
        for entity in entities {
            let finding = Finding {
                id: entity.id(),
                part: part.clone(),
                page: entity.location().page(),
                label: entity.label().clone(),
            };
            match visibility(entity) {
                Some(Visibility::Withheld(selection, leak_profile)) => {
                    document.withheld.push(Withheld {
                        finding,
                        selection,
                        leak_profile,
                    });
                }
                Some(Visibility::Disclosed(why)) => {
                    document.disclosed.push(Disclosed { finding, why });
                }
                None => continue,
            }
            decisions(entity, &mut document.decisions);
            let redacted = entity
                .audit()
                .line()
                .find(|event| matches!(event.kind, AuditKind::Redacted(_)))
                .map(|event| event.timestamp);
            document.redacted_at = document.redacted_at.max(redacted);
        }
    }

    /// Record a stripped item under its document.
    pub(crate) fn strip(&mut self, item: StrippedItem) {
        self.document(&item.part).stripped.push(item);
    }

    /// The certificate of the report `report` with digest `digest`.
    pub(crate) fn finish(self, report: Uuid, digest: AuditHash) -> Certificate {
        let documents = self
            .0
            .into_values()
            .map(|mut document| {
                document.decisions.sort_by_key(|decision| decision.at);
                document
            })
            .collect();
        Certificate {
            report,
            digest,
            documents,
        }
    }
}

/// Whether the output hides a finding, and on what decision.
enum Visibility {
    Withheld(Selected, LeakProfile),
    Disclosed(Disclosure),
}

/// Whether the output hides `entity`, or `None` for one detection dropped,
/// which was never a finding.
fn visibility<M: Modality>(entity: &Entity<M>) -> Option<Visibility> {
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

/// Append each reviewer decision on `entity`'s line to `into`, oldest first.
fn decisions<M: Modality>(entity: &Entity<M>, into: &mut Vec<Decision>) {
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

#[cfg(test)]
mod tests {
    use elide_core::audit::AuditEvent;
    use elide_core::audit::redaction::{Redacted, RuleMatch};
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
