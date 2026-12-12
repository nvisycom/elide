//! [`Analyzed`]: how far an analysis reached into a document, which the report
//! records for its issuer.

use std::collections::BTreeMap;

use elide_core::audit::AuditHash;
use elide_core::entity::LabelRef;
use elide_core::primitive::ComponentId;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::PartId;

/// A modality analyzed, with the recognizers and enrichers that ran over it.
///
/// A modality with no recognizer had nothing search its parts for the labels in
/// scope; what its format labels as hidden content (a metadata field, a comment
/// under `FlagEverything`) is still found, as the policy says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, AuditHash)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "A modality analyzed, with the recognizers and enrichers that ran over it.\n\
        \n\
        A modality with no recognizer had nothing search its parts for the labels in \
        scope; what its format labels as hidden content (a metadata field, a comment \
        under `flag_everything`) is still found, as the policy says."
    )
)]
pub struct Analyzed {
    /// The modality's [name] (`text`, `image`).
    ///
    /// [name]: elide_core::modality::Modality::NAME
    pub modality: String,
    /// Each recognizer that searched its parts, in the order added.
    pub recognizers: Vec<ComponentId>,
    /// Each enricher whose output its recognizers searched (an OCR or
    /// speech-to-text model), in the order run. A [re-analysis] restores an
    /// earlier output rather than running the enricher again, and still lists
    /// it.
    ///
    /// [re-analysis]: crate::Orchestrator::re_analyze
    pub enrichers: Vec<ComponentId>,
}

/// How far an analysis reached, which only an analysis records: applying a
/// report carries it as it was.
#[derive(Debug, Default, AuditHash)]
pub(crate) struct Coverage {
    /// The labels the request put in scope, sorted: its whole vocabulary,
    /// whether or not anything could find each.
    pub(crate) in_scope: Vec<LabelRef>,
    /// Each modality a pipeline analyzed, sorted by modality.
    pub(crate) analyzed: Vec<Analyzed>,
    /// Each part no pipeline analyzed, with its modality's name.
    pub(crate) unanalyzed: BTreeMap<PartId, String>,
}

impl Coverage {
    /// Record `labels` as the ones in scope, sorted and each once.
    pub(crate) fn set_in_scope(&mut self, labels: impl IntoIterator<Item = LabelRef>) {
        let mut labels: Vec<LabelRef> = labels.into_iter().collect();
        labels.sort_unstable();
        labels.dedup();
        self.in_scope = labels;
    }

    /// Record that a pipeline ran `analyzed` over one or more parts.
    pub(crate) fn record(&mut self, analyzed: Analyzed) {
        if let Err(at) = self
            .analyzed
            .binary_search_by(|known| known.modality.cmp(&analyzed.modality))
        {
            self.analyzed.insert(at, analyzed);
        }
    }
}
