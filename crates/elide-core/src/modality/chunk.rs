//! [`Chunk<M>`]: one decoded unit of a streamed source.

use std::collections::HashSet;

use hipstr::HipStr;

use super::{Modality, ResolvedHint};
use crate::content::ContentClass;
use crate::entity::LabelRef;

/// One decoded unit a [`ChunkReader`] yields: a segment of its stream.
///
/// It carries the segment's data, location, and hints, and what the segment is.
/// A segment is whatever unit its format addresses on its own: a passage of a
/// body, a document property, an EXIF tag, a mail header, a comment, a cell.
/// Beside its data, it may carry an [`id`](Self::id) its format names it by
/// (`dc:creator`, `GPSLatitude`), a [`label`](Self::label) saying what the
/// whole segment is (the author field is a person), and a
/// [`class`](Self::class) saying what kind of content it is, over its stream's.
///
/// `data` is the per-modality wire payload; `location` is the coordinate the
/// source accepts in [`read_at`] / [`write_at`] to address the same chunk
/// again. `hints` carries out-of-band [`ResolvedHint`]s the chunk's structural
/// neighbours surface (CSV/XLSX column headers, JSON object keys, table
/// headers) for context-aware recognizers, each a *located* piece of context
/// paired with its text, so a boost it causes can be traced back. Sources
/// without such metadata leave it empty.
///
/// [`ChunkReader`]: super::ChunkReader
/// [`read_at`]: super::DataReader::read_at
/// [`write_at`]: super::DataWriter::write_at
#[derive(Debug, Clone)]
pub struct Chunk<M: Modality> {
    /// Coordinate addressing this chunk inside the source.
    pub location: M::Location,
    /// Wire payload at the chunk's location.
    pub data: M::Data,
    /// Out-of-band, located context hints recognizers should treat as
    /// in-context (column headers, parent element text, …), each paired with
    /// its content for keyword matching. Empty when the source has no such
    /// metadata to surface.
    pub hints: Vec<ResolvedHint<M>>,
    /// The id its format names the segment by, unique within its stream and
    /// stable across a decode and an encode of the same input; `None` for a
    /// segment addressed only by where it is.
    pub id: Option<HipStr<'static>>,
    /// What the whole segment is, when its format knows: the entity it is
    /// flagged as, and the label a scan selects it by.
    pub label: Option<LabelRef>,
    /// What kind of content the segment is, when it differs from its
    /// stream's: a hidden header in a stream of visible ones.
    pub class: Option<ContentClass>,
}

impl<M: Modality> Chunk<M> {
    /// Chunk over `data` at `location`, with no context hints.
    pub fn new(location: M::Location, data: M::Data) -> Self {
        Self {
            location,
            data,
            hints: Vec::new(),
            id: None,
            label: None,
            class: None,
        }
    }

    /// This chunk, named `id` by its format.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<HipStr<'static>>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// This chunk, labelled as a whole by `label`.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<LabelRef>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// This chunk, of `class` over its stream's.
    #[must_use]
    pub fn with_class(mut self, class: ContentClass) -> Self {
        self.class = Some(class);
        self
    }

    /// The class of this chunk in a stream of class `stream`: its own, else
    /// its stream's.
    #[must_use]
    pub fn class_in(&self, stream: ContentClass) -> ContentClass {
        self.class.unwrap_or(stream)
    }

    /// Attach out-of-band context hints.
    #[must_use]
    pub fn with_hints(mut self, hints: Vec<ResolvedHint<M>>) -> Self {
        self.hints = hints;
        self
    }
}

/// The first of `ids` that repeats an earlier one, if any.
///
/// A segment's id names one segment of its stream, so a stream that names two
/// alike is refused: a redaction or a review addressing one would reach both.
pub fn repeated_id<'a>(ids: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut seen = HashSet::new();
    ids.into_iter().find(|id| !seen.insert(*id))
}
