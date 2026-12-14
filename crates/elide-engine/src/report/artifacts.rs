//! [`Artifacts`]: the enrichment content a document's analysis produced.
//!
//! It is keyed the same way as its [`Report`] but carries *content* rather than
//! *references*. A [`Report`] is references only, each entity is a location
//! into a part plus its audit trail, adding no content of its own. Enrichment
//! (an image's OCR `Layout`, an audio clip's STT `Transcription`) is the
//! opposite: it is content *extracted from* a part, the very thing an entity's
//! location points into. Keeping it out of the report preserves that
//! separation; it lives here, in a parallel structure with the same
//! parts-by-[`PartId`] shape, the document's own artifact at the [root].
//!
//! Its purpose is re-recognition after a time gap: persist the [`Artifacts`]
//! alongside the report, and [`re_analyze`] seeds each group's recognition with
//! its artifact so the OCR/transcript is reused instead of recomputed.
//!
//! [`Report`]: crate::report::Report
//! [root]: PartId::root
//! [`re_analyze`]: crate::Orchestrator::re_analyze

use std::any::TypeId;
use std::collections::BTreeMap;

use elide_codec::Document;
use elide_core::audit::AuditDigest;
use elide_core::modality::Modality;

use super::group::{ArtifactGroup, ErasedGroup};
use crate::PartId;
use crate::schema::digest;

/// One group's enrichment artifact plus its modality routing, the artifact-side
/// mirror of a report entry.
///
/// The [`TypeId`] downcasts the artifact for a caller; the modality *name* tags
/// it on the wire (an artifact type is not tied to one modality, `Text` and
/// `Tabular` share `Tokens`, so the name cannot be recovered from the artifact
/// itself and is captured from `M::NAME` at insert time).
pub(crate) struct ArtifactEntry {
    pub(crate) modality: ModalityTag,
    pub(crate) artifact: Box<dyn ArtifactGroup>,
}

/// Which modality an artifact was produced for: its [`TypeId`], to downcast the
/// artifact, and its name, to tag it on the wire.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModalityTag {
    pub(crate) id: TypeId,
    pub(crate) name: &'static str,
}

impl ModalityTag {
    /// The tag of modality `M`.
    pub(crate) fn of<M: Modality>() -> Self {
        Self {
            id: TypeId::of::<M>(),
            name: M::NAME,
        }
    }

    /// The tag of the modality `group` holds.
    pub(crate) fn of_group(group: &dyn ErasedGroup) -> Self {
        Self {
            id: group.modality(),
            name: group.modality_name(),
        }
    }
}

/// Every enriched part's artifact from an analysis of one document, by
/// [`PartId`].
///
/// It carries its document's [source], and is keyed exactly as the [`Report`]
/// keys its parts: the document's own artifact is under the [root].
/// [`re_analyze`] refuses a set made from another document, so one document's
/// content never seeds another's.
///
/// Produced beside a [`Report`] by [`analyze`] (see [`AnalyzedDocument`]) and
/// consumed by [`re_analyze`]. A part is in the set only when it was enriched
/// or restored, even to an empty artifact (an image OCR'd to no text); a part
/// of a modality with nothing to enrich (metadata, whose artifact is
/// [`NoArtifact`]) has no entry.
///
/// [`Report`]: crate::report::Report
/// [source]: Self::source
/// [root]: PartId::root
/// [`re_analyze`]: crate::Orchestrator::re_analyze
/// [`analyze`]: crate::Orchestrator::analyze
/// [`AnalyzedDocument`]: crate::report::AnalyzedDocument
/// [`NoArtifact`]: elide_core::modality::NoArtifact
pub struct Artifacts {
    /// Its document's source.
    pub(crate) source: AuditDigest,
    pub(crate) parts: BTreeMap<PartId, ArtifactEntry>,
}

impl Artifacts {
    /// An empty set of the document whose [source] is `source`, no parts.
    ///
    /// [source]: Document::source
    #[must_use]
    pub fn new(source: AuditDigest) -> Self {
        Self {
            source,
            parts: BTreeMap::new(),
        }
    }

    /// The [source] of the set's document: the digest of its bytes and decode
    /// policy.
    ///
    /// [source]: Document::source
    #[must_use]
    pub fn source(&self) -> AuditDigest {
        self.source
    }

    /// Whether the set was made from `document` (its source is the document's),
    /// so it can seed a re-analysis of it.
    #[must_use]
    pub fn covers(&self, document: &Document) -> bool {
        document.source() == self.source
    }

    /// Whether the set holds no part, as when it serializes to `parts: []`.
    ///
    /// A part whose artifact is empty (an image OCR'd to no text) still counts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// The enrichment [`artifact`] of part `id`, as modality `P`.
    ///
    /// Read-only. `None` for an unknown part or a modality mismatch.
    ///
    /// [`artifact`]: Modality::Artifact
    pub fn part<P: Modality>(&self, id: &PartId) -> Option<&P::Artifact> {
        let entry = self.parts.get(id)?;
        if entry.modality.id != TypeId::of::<P>() {
            return None;
        }
        entry.artifact.as_any().downcast_ref::<P::Artifact>()
    }

    /// Set the artifact of the part `id`, as modality `P`, replacing any
    /// already set for that part.
    #[must_use]
    pub fn insert_part<P: Modality>(mut self, id: PartId, artifact: P::Artifact) -> Self
    where
        P::Artifact: serde::Serialize,
    {
        self.set_part(id, ModalityTag::of::<P>(), Box::new(artifact));
        self
    }

    /// Store an already-erased part artifact (the analyze and read-back paths).
    pub(crate) fn set_part(
        &mut self,
        id: PartId,
        modality: ModalityTag,
        artifact: Box<dyn ArtifactGroup>,
    ) {
        self.parts.insert(id, ArtifactEntry { modality, artifact });
    }

    /// A digest of the set, what a [`Schema`] checks it against when it is read
    /// back: an altered layout would change what re-analysis reads.
    ///
    /// [`Schema`]: crate::schema::Schema
    #[must_use]
    pub fn digest(&self) -> AuditDigest {
        digest(self)
    }
}

#[cfg(test)]
mod tests {
    use elide_core::modality::text::{Text, Tokens};
    use elide_core::primitive::Confidence;
    use elide_image::modality::{Image, ImageLocation, Layout, LayoutRegion};
    use elide_image::primitive::{BoundingBox, Point};

    use super::*;
    use crate::report::test_support::SOURCE;

    #[test]
    fn a_layout_read_back_keeps_its_digest() {
        let region = ImageLocation::new(BoundingBox::new(
            Point::new(0.1 + 0.2, 1.0 / 3.0),
            Point::new(640.0 / 7.0, 99.999_95),
        ));
        let confidence = Confidence::new(0.1 + 0.7).unwrap();
        let layout = Layout::new(vec![
            LayoutRegion::new(region, "Alice").with_confidence(confidence),
        ]);
        let back: Layout = serde_json::from_str(&serde_json::to_string(&layout).unwrap()).unwrap();
        let digest = |layout: Layout| {
            Artifacts::new(SOURCE)
                .insert_part::<Image>(PartId::leaf("scan.png"), layout)
                .digest()
        };
        assert_eq!(digest(back), digest(layout));
    }

    #[test]
    fn a_set_with_an_empty_artifact_is_not_empty() {
        assert!(Artifacts::new(SOURCE).is_empty());
        let set =
            Artifacts::new(SOURCE).insert_part::<Text>(PartId::leaf("a.txt"), Tokens::default());
        assert!(!set.is_empty());
    }
}
