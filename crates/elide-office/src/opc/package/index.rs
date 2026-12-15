//! [`Index`]: a package read once, with every part classified.
//!
//! The one place a part's [`PartKind`] is decided: by its content type and the
//! relationships that reach it, never by its path. The engine's extraction
//! roles and the sanitizer's removals both read the kind from here, so the two
//! can never disagree about what a part is.

use std::collections::HashMap;
use std::fmt::Display;
use std::str;

use elide_core::{Error, Result};

use crate::opc::package::archive::{self, RawPart};
use crate::opc::package::content_types::{CONTENT_TYPES_PART, ContentType, ContentTypes};
use crate::opc::package::kind::{PartKind, Reached};
use crate::opc::package::part::PartPath;
use crate::opc::package::relationships::{self, COMMENTS, Relationship};

/// A relationships part as the index reads it.
pub(crate) struct RelsPart {
    /// The part whose relationships these are, `None` for the package's own.
    pub(crate) source: Option<PartPath>,
    pub(crate) relationships: Vec<Relationship>,
}

/// What reaches a part through the package's relationships.
#[derive(Default)]
struct Incoming {
    /// The relationships that target the part, as far as they decide its kind.
    reached: Reached,
    /// Whether the source of one of them has comments.
    from_commented: bool,
    /// The parts whose relationships target it.
    sources: Vec<PartPath>,
}

/// The package read once: its parts, their content types, and every part's
/// relationships.
pub(crate) struct Index {
    pub(crate) parts: Vec<RawPart>,
    pub(crate) content_types: ContentTypes,
    /// Each relationships part, keyed by its path.
    pub(crate) relationships: HashMap<PartPath, RelsPart>,
    /// Where each part sits in [`parts`](Self::parts).
    positions: HashMap<PartPath, usize>,
    /// What reaches each part of the package that a relationship targets.
    incoming: HashMap<PartPath, Incoming>,
}

impl Index {
    /// Read the package `document`, refusing a part or a package past the
    /// archive's size caps.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the package, its content-types
    /// manifest, or a relationships part cannot be read, or a size cap is
    /// exceeded.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn read(document: &[u8]) -> Result<Self> {
        let parts = archive::read(
            document,
            archive::MAX_PART_BYTES,
            archive::MAX_PACKAGE_BYTES,
        )?;
        let positions: HashMap<PartPath, usize> = parts
            .iter()
            .enumerate()
            .map(|(at, part)| (part.path.clone(), at))
            .collect();
        let manifest = positions
            .get(&PartPath::from(CONTENT_TYPES_PART))
            .map(|&at| &parts[at])
            .ok_or_else(|| Error::malformed(format!("missing `{CONTENT_TYPES_PART}`")))?;
        let content_types = ContentTypes::parse(text(&manifest.path, &manifest.bytes)?)?;
        let mut relationships = HashMap::new();
        for RawPart { path, bytes } in parts.iter().filter(|part| part.path.is_relationships()) {
            let rels = RelsPart {
                source: relationships::source_of(path),
                relationships: relationships::parse(text(path, bytes)?)?,
            };
            relationships.insert(path.clone(), rels);
        }
        let mut index = Self {
            parts,
            content_types,
            relationships,
            positions,
            incoming: HashMap::new(),
        };
        index.incoming = index.read_incoming();
        Ok(index)
    }

    /// What reaches each part a relationship targets.
    ///
    /// Only parts the package holds get an entry: a target it lacks is no part
    /// to classify, and keyed anyway it would grow the index past what the
    /// archive's size caps bound.
    fn read_incoming(&self) -> HashMap<PartPath, Incoming> {
        let mut incoming: HashMap<PartPath, Incoming> = HashMap::new();
        for RelsPart {
            source,
            relationships,
        } in self.relationships.values()
        {
            let from_commented = source.as_ref().is_some_and(|source| {
                self.relationships_of(source)
                    .iter()
                    .any(|rel| rel.rel_type == COMMENTS)
            });
            for rel in relationships {
                if let Some(target) = rel
                    .target_part(source.as_ref())
                    .filter(|target| self.positions.contains_key(target))
                {
                    let reaching = incoming.entry(target).or_default();
                    reaching.reached.record(&rel.rel_type);
                    reaching.from_commented |= from_commented;
                    reaching.sources.extend(source.clone());
                }
            }
        }
        incoming
    }

    /// The part at `path`, if the package has it.
    pub(crate) fn part(&self, path: &PartPath) -> Option<&RawPart> {
        self.positions.get(path).map(|&at| &self.parts[at])
    }

    /// The parts whose relationships target `part`.
    pub(crate) fn sources(&self, part: &PartPath) -> &[PartPath] {
        self.incoming
            .get(part)
            .map_or(&[], |incoming| incoming.sources.as_slice())
    }

    /// The parts `part`'s relationships of type `rel_type` target.
    pub(crate) fn related<'a>(
        &'a self,
        part: &'a PartPath,
        rel_type: &'a str,
    ) -> impl Iterator<Item = PartPath> + 'a {
        self.relationships_of(part)
            .iter()
            .filter(move |rel| rel.rel_type == rel_type)
            .filter_map(move |rel| rel.target_part(Some(part)))
    }

    /// The relationships whose source is `part`.
    pub(crate) fn relationships_of(&self, part: &PartPath) -> &[Relationship] {
        self.relationships
            .get(&relationships::rels_of(part))
            .map_or(&[], |rels| rels.relationships.as_slice())
    }

    /// The content type of `part`, if the manifest names one.
    pub(crate) fn content_type(&self, part: &PartPath) -> Option<&ContentType> {
        self.content_types.of(part)
    }

    /// Whether `part` holds XML: its content type is an XML type, or the legacy
    /// VML drawing type (XML that predates the `+xml` naming).
    pub(crate) fn is_xml(&self, part: &PartPath) -> bool {
        !part.is_content_types() && self.content_type(part).is_some_and(ContentType::is_xml)
    }

    /// The kind of `part`.
    ///
    /// The content type decides, with the relationship that reaches the part
    /// where the content type cannot (the thumbnail, an imported chunk). A
    /// legacy VML drawing of a part that has comments holds that part's comment
    /// shapes, the comment text mirrored as drawn boxes, so it is comments too.
    pub(crate) fn kind(&self, part: &PartPath) -> PartKind {
        let incoming = self.incoming.get(part);
        let content_type = self.content_type(part);
        let reached = incoming.map_or_else(Reached::default, |incoming| incoming.reached);
        let is_vml = content_type.is_some_and(ContentType::is_vml_drawing);
        if is_vml && incoming.is_some_and(|incoming| incoming.from_commented) {
            PartKind::Comments
        } else {
            PartKind::of(part, content_type, reached)
        }
    }
}

/// The part `path`'s bytes as UTF-8 text.
pub(crate) fn text(path: impl Display, bytes: &[u8]) -> Result<&str> {
    str::from_utf8(bytes).map_err(|_| Error::malformed(format!("part `{path}` is not UTF-8")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::pack_parts;

    /// A relationship to a part the package lacks adds nothing to classify.
    #[test]
    fn only_parts_the_package_holds_are_reached() {
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="t" Target="word/document.xml"/><Relationship Id="rId2" Type="t" Target="word/gone1.xml"/><Relationship Id="rId3" Type="t" Target="word/gone2.xml"/></Relationships>"#;
        let manifest = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/></Types>"#;
        let package = pack_parts(&[
            ("[Content_Types].xml", manifest.as_bytes()),
            ("_rels/.rels", rels.as_bytes()),
            ("word/document.xml", b"<d/>"),
        ]);
        let index = Index::read(&package).unwrap();
        let reached: Vec<&str> = index.incoming.keys().map(PartPath::as_str).collect();
        assert_eq!(reached, ["word/document.xml"]);
    }
}
