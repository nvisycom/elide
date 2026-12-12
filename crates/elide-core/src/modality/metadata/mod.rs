//! [`Metadata`] modality: a document's named out-of-band fields, addressed by
//! key.
//!
//! Formats carry metadata separate from their content: a photo's EXIF tags, a
//! file's inode timestamps and provenance attributes, a Word document's core
//! properties. Each such field is a `key -> value` pair that can name a person,
//! place, device, or time just as content can, so a field is a redaction
//! subject in its own right.
//!
//! All metadata fields share one shape, a keyed text value ([`MetadataData`]),
//! so they are one modality, [`Metadata`]. A value is text and is recognized
//! like text: the location is the field's key, optionally narrowed to a byte
//! range of its value ([`MetadataLocation`]), and redaction is a text treatment
//! of the value ([`TextReplacement`]): a removal of the whole value drops the
//! field. The *source* of a field (an image's EXIF, a file's inode, a
//! document's properties) is not a modality distinction: an artifact exposes
//! metadata as one of its aspects, and the engine tells two artifacts' metadata
//! apart by their `PartId`, not by the modality type. Each format's handler
//! reads and writes its own metadata within its own single encode.

mod data;
mod location;

use std::ops::Range;

pub use self::data::MetadataData;
pub use self::location::MetadataLocation;
use super::text::TextReplacement;
use super::{Modality, NoArtifact, TextRecognizable};

/// The metadata modality: a document's out-of-band named fields, as subjects.
///
/// EXIF tags, filesystem timestamps and attributes, document properties: each a
/// redaction subject.
///
/// One modality for every metadata source: a field is a keyed
/// [`MetadataLocation`] holding [`MetadataData`], hidden by a
/// [`TextReplacement`] of its value. Which artifact a field belongs to is a
/// matter of the entity's `PartId`, not the modality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The metadata modality: a document's named out-of-band fields (EXIF tags, \
        filesystem timestamps, document properties), each a redaction subject. A \
        field is located by its key and hidden by a text replacement of its value."
    )
)]
pub struct Metadata;

impl Modality for Metadata {
    type Artifact = NoArtifact;
    type Data = MetadataData;
    type Location = MetadataLocation;
    type Replacement = TextReplacement;

    const NAME: &'static str = "metadata";
}

impl TextRecognizable for Metadata {
    fn as_text<'a>(data: &'a MetadataData, _artifact: Option<&'a NoArtifact>) -> Option<&'a str> {
        Some(data.as_str())
    }

    fn locate(
        range: Range<usize>,
        data: &MetadataData,
        _artifact: Option<&NoArtifact>,
    ) -> Option<MetadataLocation> {
        Some(MetadataLocation::new(data.key.clone()).with_span(range))
    }
}
