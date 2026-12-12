//! [`PartId`]: the tree path that addresses one part across a nested document.
//!
//! A [`Document`] knows only its own parts' *local* ids (a zip entry name, a
//! PDF object ref), unique within that one document. When one document nests
//! another (a DOCX with an embedded spreadsheet, a mailbox of messages), two
//! documents can share a local id, so a local id alone can't key the report.
//! `PartId` is the **path** the orchestrator composes as it descends, one
//! segment per document level crossed, so every leaf has a unique address
//! regardless of depth.
//!
//! [`Document`]: elide_codec::Document

use std::fmt;

use elide_codec::LocalId;
use elide_core::audit::{AuditHash, AuditHasher};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smallvec::SmallVec;

/// A path from the document a report covers to one of its parts, a segment per
/// level.
///
/// The empty path, the [root], is the document's own content; each container
/// part appends its [`LocalId`], and nesting appends more.
///
/// Keyed on by [`Report`] / [`Artifacts`], so it is `Ord`, in path order:
/// segment by segment, a path before the paths it contains. Each segment is
/// opaque to the orchestrator, joined only structurally (never
/// string-concatenated, a segment can itself contain any delimiter). Backed by
/// a `SmallVec` sized for two inline segments: the document's own content and
/// its direct and once-nested parts allocate nothing, and only deeper nesting
/// spills to the heap.
///
/// [root]: Self::root
/// [`Report`]: crate::report::Report
/// [`Artifacts`]: crate::report::Artifacts
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct PartId(SmallVec<[LocalId; 2]>);

impl PartId {
    /// The empty path: the document's own content.
    #[must_use]
    pub fn root() -> Self {
        Self::default()
    }

    /// A one-segment path from `segment`: a part of the document, at its top
    /// level.
    #[must_use]
    pub fn leaf(segment: impl Into<LocalId>) -> Self {
        Self::root().child(segment)
    }

    /// A path from its segments, top-level part first, the inverse of
    /// [`segments`]. The wire form (de)serializes a `PartId` as a segment
    /// array, and reconstruction rebuilds it here; a path is never
    /// string-joined, so any delimiter inside a segment survives the round
    /// trip.
    ///
    /// [`segments`]: Self::segments
    #[must_use]
    pub fn from_segments(segments: impl IntoIterator<Item = String>) -> Self {
        Self(segments.into_iter().map(LocalId::new).collect())
    }

    /// Extend `self` by one segment, the orchestrator's descent step, forming
    /// the child part's path from its parent's path plus the child's
    /// [`LocalId`].
    #[must_use]
    pub fn child(&self, segment: impl Into<LocalId>) -> Self {
        let mut segments = self.0.clone();
        segments.push(segment.into());
        Self(segments)
    }

    /// The path's segments as string slices, top-level part first.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(LocalId::as_str)
    }

    /// This path's last segment: the part's local id in its immediate
    /// container. Empty for the root.
    #[must_use]
    pub fn last_segment(&self) -> &str {
        self.0.last().map_or("", LocalId::as_str)
    }

    /// The number of segments in the path: 0 for the document's own content, 1
    /// for a part at its top level.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.0.len()
    }

    /// Whether this is the root, the document's own content.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `part` is this part or lies inside it: this path is a prefix of
    /// `part`'s.
    #[must_use]
    pub fn contains(&self, part: &PartId) -> bool {
        part.0.starts_with(&self.0)
    }
}

/// Digested as its segments, in order.
impl AuditHash for PartId {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(self.0.as_slice());
    }
}

impl fmt::Display for PartId {
    /// A human-readable path, segments joined by `›`, and `(document)` for the
    /// root (a display convenience for error messages and logs, never parsed
    /// back).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_root() {
            return f.write_str("(document)");
        }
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
    /// Serialize as its segment array, top-level part first; the root is empty.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.segments())
    }
}

impl<'de> Deserialize<'de> for PartId {
    /// Deserialize from its segment array.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<String>::deserialize(deserializer).map(Self::from_segments)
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
    fn a_path_reads_back_from_its_segments() {
        let id = PartId::leaf("a.docx").child("word/document.xml");
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, r#"["a.docx","word/document.xml"]"#);
        assert_eq!(serde_json::from_str::<PartId>(&json).unwrap(), id);
        assert_eq!(serde_json::to_string(&PartId::root()).unwrap(), "[]");
        assert_eq!(
            serde_json::from_str::<PartId>("[]").unwrap(),
            PartId::root()
        );
    }

    #[test]
    fn the_root_is_the_document_and_contains_every_part() {
        let root = PartId::root();
        assert!(root.is_root());
        assert_eq!(root.depth(), 0);
        assert_eq!(root.last_segment(), "");
        assert!(root.contains(&PartId::leaf("page-1.png").child("x")));
        assert!(root < PartId::leaf("a"));
    }

    #[test]
    fn a_leaf_is_a_one_segment_depth_1_path() {
        let id = PartId::leaf("word/media/image1.png");
        assert_eq!(id.depth(), 1);
        assert!(!id.is_root());
        assert_eq!(id.last_segment(), "word/media/image1.png");
        assert_eq!(id.segments().collect::<Vec<_>>(), ["word/media/image1.png"]);
    }

    #[test]
    fn child_appends_one_segment_per_container_level() {
        // A DOCX's embedded workbook's chart: three container levels.
        let embedded = PartId::leaf("word/embeddings/sheet.xlsx");
        let nested = embedded.child("xl/media/chart.png");
        assert_eq!(nested.depth(), 2);
        assert_eq!(
            nested.segments().collect::<Vec<_>>(),
            ["word/embeddings/sheet.xlsx", "xl/media/chart.png"]
        );
        assert_eq!(nested.last_segment(), "xl/media/chart.png");

        let deeper = nested.child("a.zip").child("b.png");
        assert_eq!(deeper.depth(), 4);
        assert_eq!(deeper.last_segment(), "b.png");
    }

    #[test]
    fn two_containers_sharing_a_local_id_are_distinct_paths() {
        // The collision the path prevents: the same local id in two embedded
        // documents must not key to the same part.
        let a = PartId::leaf("message-1.eml").child("part-2.png");
        let b = PartId::leaf("message-2.eml").child("part-2.png");
        assert_ne!(a, b);
        assert_eq!(a.last_segment(), b.last_segment());
    }

    #[test]
    fn from_segments_is_the_inverse_of_segments() {
        let id = PartId::leaf("message-1.eml").child("part-2.png");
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
        let nested = PartId::leaf("message-1.eml").child("part-2.png");
        assert_eq!(nested.to_string(), "message-1.eml › part-2.png");
        assert_eq!(PartId::leaf("only").to_string(), "only");
        assert_eq!(PartId::root().to_string(), "(document)");
    }
}
