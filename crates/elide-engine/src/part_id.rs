//! [`PartId`]: the tree path that addresses one part across a nested document.
//!
//! A [`Document`](elide_codec::Document) knows only its own parts' *local* ids
//! (a zip entry name, a PDF object ref), unique within that one document. When
//! one document nests another (a bundle of DOCX; a DOCX with an embedded
//! spreadsheet), two documents can share a local id, so a local id alone can't
//! key the report. `PartId` is the **path** the orchestrator composes as it
//! descends, one segment per document level crossed, so every leaf has a
//! unique address regardless of depth.

use std::fmt;

use elide_codec::LocalId;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smallvec::{SmallVec, smallvec};

/// A path from a named document to one part, a segment per level.
///
/// The first segment is the document's name, which alone addresses the
/// document's own content; each container part appends its [`LocalId`], and
/// nesting appends more.
///
/// Keyed on by [`Report`](crate::report::Report) / [`Artifacts`](crate::report::Artifacts),
/// so it is `Ord`, in path order: segment by segment, a path before the
/// paths it contains. Each segment is opaque to the orchestrator, joined
/// only structurally (never string-concatenated, a segment can itself contain
/// any delimiter). Backed by a `SmallVec` sized for two inline segments: a
/// document's own content and its direct parts allocate nothing, and only
/// genuine nesting spills to the heap.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PartId(SmallVec<[LocalId; 2]>);

impl PartId {
    /// A one-segment path from `segment`: a document's name, addressing the
    /// document's own content.
    #[must_use]
    pub fn leaf(segment: impl Into<LocalId>) -> Self {
        Self(smallvec![segment.into()])
    }

    /// A path from its segments, top-level container first, the inverse of
    /// [`segments`](Self::segments). The wire form (de)serializes a `PartId` as a
    /// segment array, and reconstruction rebuilds it here; a path is never
    /// string-joined, so any delimiter inside a segment survives the round trip.
    #[must_use]
    pub fn from_segments(segments: impl IntoIterator<Item = String>) -> Self {
        Self(segments.into_iter().map(LocalId::new).collect())
    }

    /// Extend `self` by one segment, the orchestrator's descent step, forming
    /// the child part's path from its parent's path plus the child's [`LocalId`].
    #[must_use]
    pub fn child(&self, segment: impl Into<LocalId>) -> Self {
        let mut segments = self.0.clone();
        segments.push(segment.into());
        Self(segments)
    }

    /// The path's segments as string slices, top-level container first.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(LocalId::as_str)
    }

    /// This path's last segment: the part's local id in its immediate
    /// container, or the document's name for its own content. Empty for an
    /// empty path.
    #[must_use]
    pub fn last_segment(&self) -> &str {
        self.0.last().map_or("", LocalId::as_str)
    }

    /// The number of segments in the path: 1 for a document's own content.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.0.len()
    }

    /// Whether this path has no segments. A path built by the orchestrator
    /// never is.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `part` is this part or lies inside it: this path is a prefix of
    /// `part`'s.
    #[must_use]
    pub fn contains(&self, part: &PartId) -> bool {
        part.0.starts_with(&self.0)
    }
}

impl fmt::Display for PartId {
    /// A human-readable path, segments joined by `›` (a display convenience for
    /// error messages and logs, never parsed back).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, seg) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" › ")?;
            }
            f.write_str(seg.as_str())?;
        }
        Ok(())
    }
}

impl Serialize for PartId {
    /// Serialize as its segment array, top-level container first.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.segments())
    }
}

impl<'de> Deserialize<'de> for PartId {
    /// Deserialize from its segment array, which must hold at least one.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let segments = Vec::<String>::deserialize(deserializer)?;
        if segments.is_empty() {
            return Err(D::Error::custom("part id must have at least one segment"));
        }
        Ok(Self::from_segments(segments))
    }
}

impl From<&'static str> for PartId {
    fn from(id: &'static str) -> Self {
        Self::leaf(id)
    }
}

impl From<String> for PartId {
    fn from(id: String) -> Self {
        Self::leaf(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_reads_back_from_its_segments_and_never_empty() {
        let id = PartId::leaf("bundle.zip")
            .child("a.docx")
            .child("word/document.xml");
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, r#"["bundle.zip","a.docx","word/document.xml"]"#);
        assert_eq!(serde_json::from_str::<PartId>(&json).unwrap(), id);
        assert!(serde_json::from_str::<PartId>("[]").is_err());
    }

    #[test]
    fn a_leaf_is_a_one_segment_depth_1_path() {
        let id = PartId::leaf("word/media/image1.png");
        assert_eq!(id.depth(), 1);
        assert!(!id.is_empty());
        assert_eq!(id.last_segment(), "word/media/image1.png");
        assert_eq!(id.segments().collect::<Vec<_>>(), ["word/media/image1.png"]);
    }

    #[test]
    fn child_appends_one_segment_per_container_level() {
        // A bundle -> DOCX -> embedded image: three container levels.
        let bundle = PartId::leaf("scan-A.docx");
        let nested = bundle.child("word/media/image1.png");
        assert_eq!(nested.depth(), 2);
        assert_eq!(
            nested.segments().collect::<Vec<_>>(),
            ["scan-A.docx", "word/media/image1.png"]
        );
        assert_eq!(nested.last_segment(), "word/media/image1.png");

        let deeper = nested.child("sheet.xlsx").child("xl/media/chart.png");
        assert_eq!(deeper.depth(), 4);
        assert_eq!(deeper.last_segment(), "xl/media/chart.png");
    }

    #[test]
    fn two_containers_sharing_a_local_id_are_distinct_paths() {
        // The collision the path prevents: the same local id in two bundled
        // DOCX must not key to the same part.
        let a = PartId::leaf("scan-A.docx").child("word/media/image1.png");
        let b = PartId::leaf("scan-B.docx").child("word/media/image1.png");
        assert_ne!(a, b);
        assert_eq!(a.last_segment(), b.last_segment()); // same local id …
        // … but the parent segment disambiguates them.
    }

    #[test]
    fn from_segments_is_the_inverse_of_segments() {
        let id = PartId::leaf("scan-A.docx").child("word/media/image1.png");
        let round = PartId::from_segments(id.segments().map(str::to_owned));
        assert_eq!(round, id);
        assert_eq!(round.depth(), 2);

        // A segment carrying the display delimiter survives, the wire is an
        // array, never string-joined.
        let tricky = PartId::from_segments(["a › b".to_owned(), "c".to_owned()]);
        assert_eq!(tricky.depth(), 2);
        assert_eq!(tricky.segments().collect::<Vec<_>>(), ["a › b", "c"]);
    }

    #[test]
    fn display_joins_segments_for_a_readable_path() {
        let nested = PartId::leaf("scan-A.docx").child("word/media/image1.png");
        assert_eq!(nested.to_string(), "scan-A.docx › word/media/image1.png");
        assert_eq!(PartId::leaf("only").to_string(), "only");
    }
}
