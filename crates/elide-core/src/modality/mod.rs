//! Content modalities: the kinds of medium an entity can live in.
//!
//! A modality is a *type-level* fact, not a runtime string. Each modality is a
//! marker type implementing [`Modality`], which binds together two associated
//! types: the [`Data`] a recognizer inspects (the payload, such as text bytes
//! or image pixels) and the [`Location`] an entity occupies within that medium
//! (a character range, a bounding box, a time span). Both are type-level facts,
//! so a modality, its data, and its locations can never disagree.
//!
//! Code generic over a medium takes `M: Modality` and refers to `M::Data` /
//! `M::Location`; the human-readable [`Modality::NAME`] is available for
//! serialization and logging.
//!
//! A modality is a shape, never a meaning: what a piece of content *is* (a
//! document property, a comment) is its [`ContentClass`], carried by its
//! stream and its chunks, so the same shape serves visible and hidden content
//! alike.
//!
//! The core defines the traits and ships [`text`] unconditionally, with
//! `tabular` behind its own feature so a consumer that reads no tables doesn't
//! pay for it. Each modality defines its marker type, its
//! data/location/replacement types, and the `impl Modality` that ties them
//! together (tabular reuses the text payload and replacement, varying the
//! location); image and audio live in their own crates
//! (`elide-image`, `elide-audio`), and any other medium can do the same,
//! needing no change here.
//!
//! [`Data`]: Modality::Data
//! [`Location`]: Modality::Location
//! [`ContentClass`]: crate::content::ContentClass

use std::cmp::Ordering;
use std::fmt;
use std::num::NonZeroU32;

use crate::audit::AuditHash;

#[cfg(feature = "tabular")]
pub mod tabular;
pub mod text;

mod chunk;
mod data_reader;
mod data_writer;
mod hint;
mod text_recognizable;
mod text_redactable;

pub use self::chunk::{Chunk, repeated_id};
pub use self::data_reader::{ChunkReader, DataReader};
pub use self::data_writer::DataWriter;
pub use self::hint::{Hint, ResolvedHint};
pub use self::text_recognizable::TextRecognizable;
pub use self::text_redactable::TextRedactable;

/// The payload a recognizer inspects in a modality, like text or an image.
///
/// The content a [`Modality`] presents to its recognizers: text bytes, a
/// decoded image, an audio buffer. A near-empty marker: it only fixes the
/// bounds a payload must satisfy to flow through the model.
pub trait ModalityData: Clone + fmt::Debug + Send + Sync + 'static {}

/// How two locations relate in space: disjoint, nested, or partly overlapping.
///
/// The single answer a [`ModalityLocation`] computes about how it sits against
/// another, every yes/no the detection layers branch on is read off this one
/// value, so the intersection geometry is computed once rather than re-derived
/// per question.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Overlap {
    /// No shared extent, the two are separate findings.
    Disjoint,
    /// `self` fully contains `other`: every point of `other` lies within `self`
    /// (a nesting, viewed from the container).
    Contains,
    /// `other` fully contains `self`: the mirror of [`Contains`].
    ///
    /// [`Contains`]: Overlap::Contains
    ContainedBy,
    /// The two overlap without either containing the other, coinciding by `iou`
    /// (intersection-over-union, `0.0..=1.0`).
    Crossing {
        /// How much the two coincide, as intersection-over-union: near `1.0`
        /// they claim substantially the same span (a true cross-label
        /// conflict), near `0.0` they merely touch (two distinct findings).
        iou: f32,
    },
}

/// Location within a modality's medium: *where* an entity sits.
///
/// The extension point that makes the model multimodal at the coordinate level:
/// a byte span in text, a pixel box in an image, a time range in audio.
///
/// Beyond being a marker, a location must answer three spatial questions: how
/// it [*overlaps*] another (to group co-located findings, detect cross-label
/// conflicts, and tell nesting from coincidence), how its extent [`compares`]
/// to another's (to prefer the larger, more specific span when the detection
/// layers resolve conflicts), and where it sits [*positionally*] (so a codec
/// applies redactions in a stable document order). All are intrinsic to what a
/// location *is*, so they live here rather than in a separate trait.
///
/// A location is also [`AuditHash`], so an entity's audit trail covers where
/// each step matched: the fields that define the location (offsets, box
/// corners, a time range) in a fixed order.
///
/// [*overlaps*]: ModalityLocation::overlap
/// [`compares`]: ModalityLocation::span_cmp
/// [*positionally*]: ModalityLocation::position_cmp
pub trait ModalityLocation: Clone + fmt::Debug + AuditHash + Send + Sync + 'static {
    /// How this location sits against `other`, disjoint, one containing the
    /// other, or crossing with an [`iou`] measure.
    ///
    /// The one geometry query: containment ([`Contains`]/[`ContainedBy`])
    /// models a *nesting* (a postal code inside an address) the pipeline keeps
    /// as a hierarchy, while a [`Crossing`] `iou` near `1.0` is two recognizers
    /// claiming the same span, a true conflict, and near `0.0` an incidental
    /// touch. `a.overlap(a)` is `Contains`.
    ///
    /// [`iou`]: Overlap::Crossing::iou
    /// [`Contains`]: Overlap::Contains
    /// [`ContainedBy`]: Overlap::ContainedBy
    /// [`Crossing`]: Overlap::Crossing
    fn overlap(&self, other: &Self) -> Overlap;

    /// Whether this location overlaps `other` at all.
    ///
    /// A convenience over [`overlap`]: anything but [`Disjoint`]. Touching-
    /// but-disjoint locations (e.g. `0..5` and `5..10`) do not overlap.
    ///
    /// [`overlap`]: ModalityLocation::overlap
    /// [`Disjoint`]: Overlap::Disjoint
    fn overlaps(&self, other: &Self) -> bool {
        !matches!(self.overlap(other), Overlap::Disjoint)
    }

    /// Whether this location covers all of `other`: every point of `other` lies
    /// within it.
    ///
    /// By default, when it [contains] `other` or is the same location. A
    /// modality whose locations can also name content by another anchor, such
    /// as a text mark by its raw bytes or rendered boxes, compares those too.
    ///
    /// [contains]: Overlap::Contains
    fn covers(&self, other: &Self) -> bool {
        self.overlap(other) == Overlap::Contains || self.digest() == other.digest()
    }

    /// The smallest single location covering both `self` and `other`, or `None`
    /// when the two cannot coalesce into one redactable span.
    ///
    /// The bounding range/rectangle: `[min(start), max(end))` for text/audio,
    /// the union rectangle for images. Returns `None` when the two sit in
    /// *different containers* a single span can't cross, a different line,
    /// cell, sheet, or page, because no one location can cover both without
    /// spilling over unrelated content.
    ///
    /// The anonymizer uses this to collapse overlapping redactions: a set of
    /// overlapping entities redacts as one span (the union) under the safest
    /// operator, rather than writing competing operators over the same bytes.
    /// Symmetric, and `a.union(a) == Some(a)`.
    fn union(&self, other: &Self) -> Option<Self>;

    /// Order this location against `other` by extent.
    ///
    /// [`Greater`] means this location is larger (longer text span, bigger
    /// pixel area, longer duration). Used to prefer the more specific match
    /// when resolving conflicts.
    ///
    /// [`Greater`]: std::cmp::Ordering::Greater
    fn span_cmp(&self, other: &Self) -> Ordering;

    /// Order this location against `other` by position in the medium.
    ///
    /// Earlier locations sort [`Less`]: for text/audio, by start offset (then
    /// end); for images, a stable reading order (e.g. top-to-bottom,
    /// left-to-right). Distinct from [`span_cmp`], which orders by *size*: this
    /// orders by *where*. A codec sorts a batch of redactions by this so it can
    /// apply them in a single deterministic pass.
    ///
    /// [`Less`]: std::cmp::Ordering::Less
    /// [`span_cmp`]: ModalityLocation::span_cmp
    fn position_cmp(&self, other: &Self) -> Ordering;

    /// The 1-based page this location sits on, for a modality whose documents
    /// are paged, such as a rendered PDF page or a scan.
    ///
    /// `None` by default, and for a location with no page.
    fn page(&self) -> Option<NonZeroU32> {
        None
    }
}

/// The instruction a codec applies to hide an entity in its modality.
///
/// What an [`Operator`] produces for a modality. Hiding is modality-specific
/// even though detection is not: text is removed, covered or replaced, an image
/// region covered, blurred or pixelated, an audio span removed, silenced or
/// beeped. An operator computes one of these from the entity and its data; the
/// codec writes it back into the document.
///
/// A near-empty marker, like [`ModalityData`]: which replacement an entity gets
/// is the operator's decision, never the replacement type's.
///
/// [`Operator`]: crate::redaction::Operator
pub trait ModalityReplacement: Clone + fmt::Debug + Send + Sync + 'static {}

/// Enrichment an [`Enricher`] derives from a payload for recognizers to read.
///
/// An image's OCR `Layout`, an audio clip's STT `Transcription`: context state
/// produced once per payload and read through the medium's text/location
/// projection, never entering an entity. A medium with nothing to enrich uses
/// [`NoArtifact`].
///
/// This trait is a marker over the bounds such an artifact must satisfy.
/// [`PartialEq`] lets a streaming analysis tell a fresh artifact from the seed
/// it was re-run with; whether a payload *was* enriched is tracked as presence,
/// not emptiness, so an empty artifact is a valid result, not a "not enriched"
/// sentinel. [`AuditHash`] lets a stored artifact set be checked when it is
/// read back, since what re-analysis reads from it must be what was written.
///
/// [`Enricher`]: crate::enrichment::Enricher
pub trait ModalityArtifact:
    Clone + fmt::Debug + PartialEq + AuditHash + Send + Sync + 'static
{
}

/// The artifact of a medium with nothing to enrich.
///
/// It has no values, so such a medium never has an artifact: an
/// `Option<NoArtifact>` is always [`None`], no enricher can produce one, and an
/// analysis records none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, AuditHash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The artifact of a medium with nothing to enrich. It has no \
        values, so no such artifact is ever present."
    )
)]
pub enum NoArtifact {}

impl ModalityArtifact for NoArtifact {}

/// A medium entities can be located in, typing its data, locations, and edits.
///
/// Implemented by a modality crate's marker type, binding the medium's
/// [`Data`], [`Location`], [`Replacement`], and [`Artifact`] types together at
/// compile time. The marker is a zero-sized unit struct, so it is `Copy`,
/// `Debug`, and `Eq`; that lets the generic types built over it derive their
/// impls instead of hand-writing them around a missing marker bound.
///
/// [`Data`]: Modality::Data
/// [`Location`]: Modality::Location
/// [`Replacement`]: Modality::Replacement
/// [`Artifact`]: Modality::Artifact
pub trait Modality: Copy + fmt::Debug + Eq + Send + Sync + 'static {
    /// Payload a recognizer inspects for this medium.
    type Data: ModalityData;

    /// Location type that addresses entities within this medium.
    type Location: ModalityLocation;

    /// Instruction an anonymizer produces to hide an entity.
    type Replacement: ModalityReplacement;

    /// Enrichment a recognizer reads for this medium ([`NoArtifact`] when the
    /// medium has nothing to enrich).
    type Artifact: ModalityArtifact;

    /// Stable, human-readable name for the medium (e.g. `"text"`).
    ///
    /// It is unique among modalities: a report names each part's modality by
    /// it.
    const NAME: &'static str;

    /// Whether each chunk of a stream of this modality is a segment that can
    /// say what it is.
    ///
    /// Such a segment names, labels, and classes itself ([`Chunk::id`],
    /// [`Chunk::label`], [`Chunk::class`]): a passage of text, a cell. An image
    /// or a recording is one piece of its stream's class.
    const SEGMENTED: bool = false;

    /// The location covering the whole of `chunk`, in the chunk's own
    /// coordinates.
    ///
    /// [`ChunkReader::lift`] maps it to where the segment sits in its source,
    /// as it maps a finding inside it. By default the chunk's own location,
    /// for a modality whose lift re-anchors any location onto its chunk.
    fn segment_location(chunk: &Chunk<Self>) -> Self::Location {
        chunk.location.clone()
    }
}
