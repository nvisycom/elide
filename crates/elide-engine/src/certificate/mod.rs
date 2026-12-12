//! What an applied report withheld from its document, and why.
//!
//! A [`Certificate`] is read from an [`AppliedReport`].
//!
//! A redaction certificate travels with a redacted document to whoever it is
//! handed to (a court, a records requester, a regulator) and shows what was
//! withheld, under which rule, and who reviewed it, without showing what was
//! withheld. Everything in it is read from the applied report's audit trails,
//! so it says only what the report can back. What only a deployment knows (the
//! policy's name, the output's hash, who uploaded or released a document) is
//! the deployment's to add around it.
//!
//! It names no digest of the original document. Its recipient holds the
//! redacted output, so knows all of the original but the withheld values;
//! with a digest of the original, they could fill in a guess for a
//! low-entropy value (a date of birth, an account number), hash the result,
//! and confirm it. The original's [source]
//! stays on the applied report, with the issuer, and a deployment that hands
//! out a commitment to the original salts it.
//!
//! [`AppliedReport`]: crate::report::AppliedReport
//! [source]: elide_codec::Document::source

mod decision;
mod finding;
mod stripped;

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use elide_core::audit::{AuditHash, AuditKind};
use elide_core::entity::Entity;
use elide_core::modality::{Modality, ModalityLocation};
use elide_core::redaction::HiddenContent;
use jiff::Timestamp;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use self::decision::decisions;
pub use self::decision::{Action, Decision, Reviewer};
pub use self::finding::{Disclosed, Disclosure, Finding, Withheld};
use self::finding::{Visibility, visibility};
pub use self::stripped::Stripped;
use crate::PartId;
use crate::report::{AppliedReport, StrippedItem};

/// What an applied report withheld, what it left visible, and why.
///
/// The review behind both is in its [decisions].
///
/// It holds none of the values withheld, and no digest of the original they
/// could be confirmed against. Built by [`AppliedReport::certificate`], it
/// names the report it was read from by [id] and
/// [digest], so it can be checked against that report. Its
/// findings are ordered by part, then by where they sit in the part, and its
/// decisions by when they were made.
///
/// It does not say how far the redaction reached (the labels in scope, what
/// analyzed each modality, the parts nothing analyzed): that stays on the
/// applied report it names, for the issuer to attest to if it chooses.
///
/// [`AppliedReport::certificate`]: crate::report::AppliedReport::certificate
/// [decisions]: Self::decisions
/// [id]: Self::report
/// [digest]: Self::digest
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "What an applied report withheld, what it left visible, and why.\n\
        \n\
        The review behind both is in its `decisions`. It holds none of the values \
        withheld, and no digest of the original they could be confirmed against. It \
        names the report it was read from by `report` id and `digest`, so it can be \
        checked against that report. Its `withheld` and `disclosed` findings are \
        ordered by part, then by where they sit in the part, and its `decisions` by \
        when they were made.\n\
        \n\
        It does not say how far the redaction reached (the labels in scope, what \
        analyzed each modality, the parts nothing analyzed): that stays on the \
        applied report it names."
    )
)]
pub struct Certificate {
    /// The identity of the report the certificate was read from.
    pub report: Uuid,
    /// The [digest] of that applied
    /// report.
    ///
    /// [digest]: crate::report::AppliedReport::digest
    pub digest: AuditHash,
    /// When its last finding was redacted, or `None` when none was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "When its last finding was redacted. Absent or `null` when none was."
        )
    )]
    pub redacted_at: Option<Timestamp>,
    /// Each finding the output hides, with the operator that hid it.
    pub withheld: Vec<Withheld>,
    /// Each finding the output leaves visible, with why.
    pub disclosed: Vec<Disclosed>,
    /// Each decision a reviewer made about a finding, in the order made.
    pub decisions: Vec<Decision>,
    /// The hidden content stripped from the document, by item. It names no
    /// part: a part stripped whole is not in the output, and its name could
    /// tell the recipient what it held.
    pub stripped: Vec<Stripped>,
}

impl Certificate {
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

    /// Each reviewer behind the [decisions], with
    /// how many they made and when, ordered by their first.
    ///
    /// [decisions]: Self::decisions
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

    /// An empty certificate of `applied`, naming it, to
    /// [record] its parts on.
    ///
    /// [record]: Self::record
    pub(crate) fn new(applied: &AppliedReport) -> Self {
        Self {
            report: applied.id(),
            digest: applied.digest(),
            redacted_at: None,
            withheld: Vec::new(),
            disclosed: Vec::new(),
            decisions: Vec::new(),
            stripped: Vec::new(),
        }
    }

    /// Record the entities of `part`, in the order they sit in it.
    pub(crate) fn record<M: Modality>(&mut self, part: &PartId, entities: &[Entity<M>]) {
        let mut entities: Vec<&Entity<M>> = entities.iter().collect();
        entities.sort_by(|a, b| {
            a.location()
                .position_cmp(b.location())
                .then_with(|| a.id().cmp(&b.id()))
        });
        for entity in entities {
            let finding = Finding {
                id: entity.id(),
                part: part.clone(),
                page: entity.location().page(),
                label: entity.label().clone(),
            };
            match visibility(entity) {
                Some(Visibility::Withheld(selection, leak_profile)) => {
                    self.withheld.push(Withheld {
                        finding,
                        selection,
                        leak_profile,
                    });
                }
                Some(Visibility::Disclosed(why)) => {
                    self.disclosed.push(Disclosed { finding, why });
                }
                None => continue,
            }
            decisions(entity, &mut self.decisions);
            let redacted = entity
                .audit()
                .line()
                .find(|event| matches!(event.kind, AuditKind::Redacted(_)))
                .map(|event| event.timestamp);
            self.redacted_at = self.redacted_at.max(redacted);
        }
    }

    /// Count the stripped `items` by kind of hidden content, in order.
    pub(crate) fn strip(&mut self, items: impl IntoIterator<Item = StrippedItem>) {
        let mut counts: BTreeMap<HiddenContent, usize> = BTreeMap::new();
        for item in items {
            *counts.entry(item.content).or_default() += item.count;
        }
        self.stripped = counts
            .into_iter()
            .map(|(content, count)| Stripped { content, count })
            .collect();
    }
}
