//! What an analysis detected, and what applying it redacted.
//!
//! An analysis yields the two views its detection produces, paired in an
//! [`AnalyzedDocument`]; applying the report yields an [`AppliedReport`].
//!
//! Detection yields two parallel structures, keyed the same way (by each part's
//! [`PartId`] path) but carrying opposite things. The [`Report`] holds
//! *references*, each entity a location into its part plus its audit trail,
//! which a [`Review`] changes before [`anonymize_with`]. The [`Artifacts`]
//! holds *content*, the enrichment those locations point into (an image's OCR
//! `Layout`, an audio clip's STT `Transcription`), kept out of the report so it
//! stays references-only. Persist both across a review gap and hand them to
//! [`re_analyze`] to re-recognize without re-enriching.
//!
//! How they cross a process boundary lives in [`schema`].
//!
//! [`PartId`]: crate::PartId
//! [`Review`]: crate::review::Review
//! [`anonymize_with`]: crate::Orchestrator::anonymize_with
//! [`re_analyze`]: crate::Orchestrator::re_analyze
//! [`schema`]: crate::schema

mod applied;
mod artifacts;
mod coverage;
mod detected;
mod group;
mod part;
mod parts;
mod walk;

pub use self::applied::AppliedReport;
pub use self::artifacts::Artifacts;
pub(crate) use self::artifacts::ModalityTag;
pub use self::coverage::Analyzed;
pub(crate) use self::coverage::Coverage;
pub use self::detected::Report;
pub(crate) use self::detected::ReportPart;
pub(crate) use self::group::{ArtifactGroup, EntityGroup, ErasedEntity, ErasedGroup, GroupItem};
pub use self::part::Part;
pub use self::parts::{PartEntity, Parts};
pub use self::walk::{CharsetItem, StrippedItem};
pub(crate) use self::walk::{CharsetRecord, Classed, Seen, StrippedRecord, WalkRecord};

/// The result of an analysis: its findings and the enrichment behind them.
///
/// [`report`] holds the detected entities (references into the document).
/// [`artifacts`] holds the enrichment content (OCR `Layout`, STT
/// `Transcription`) they were found in, kept apart because a report is
/// references only. Persist both across a review gap and hand them to
/// [`re_analyze`] to re-recognize without re-enriching.
///
/// [`report`]: Self::report
/// [`artifacts`]: Self::artifacts
/// [`re_analyze`]: crate::Orchestrator::re_analyze
pub struct AnalyzedDocument {
    /// The detected entities, grouped by part.
    pub report: Report,
    /// The enrichment artifact each group was detected in.
    pub artifacts: Artifacts,
}

/// Shared helpers for the analysis and review unit tests.
#[cfg(test)]
pub(crate) mod test_support {
    use elide_core::audit::AuditDigest;
    #[cfg(feature = "schema")]
    use elide_core::audit::review::Included;
    #[cfg(feature = "schema")]
    use elide_core::entity::{Entity, LabelRef};
    #[cfg(feature = "schema")]
    use elide_core::modality::text::{SourceRef, Text, TextLocation};
    #[cfg(feature = "schema")]
    use elide_core::primitive::Confidence;

    use crate::PartId;

    /// A custom [`Text`] entity located only by source, the reviewer-add shape:
    /// no decoded range, just where the selection sits in the raw bytes.
    /// Exercises the source-only (`span: None`) wire arm.
    #[cfg(feature = "schema")]
    pub(crate) fn source_only_entity(label: &str) -> Entity<Text> {
        let location = TextLocation::marked_source(SourceRef::new(0..4));
        let included = Included::new("reviewer", LabelRef::new(label), location);
        Entity::new(Confidence::MAX, included)
    }

    /// A text-shaped modality with nothing to enrich: any second modality a
    /// third party registers beside text.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
    pub(crate) struct Keyed;

    impl elide_core::modality::Modality for Keyed {
        type Artifact = elide_core::modality::NoArtifact;
        type Data = elide_core::modality::text::TextData;
        type Location = elide_core::modality::text::TextLocation;
        type Replacement = elide_core::modality::text::TextReplacement;

        const NAME: &'static str = "keyed";
    }

    impl crate::EraseFlagged for Keyed {}

    /// The [`PartId`] of the document's own content.
    pub(crate) fn doc() -> PartId {
        PartId::root()
    }

    /// A stand-in source for the document under test, which a report built by
    /// hand and never applied carries.
    pub(crate) const SOURCE: AuditDigest = AuditDigest::from_bytes([7; 32]);
}
