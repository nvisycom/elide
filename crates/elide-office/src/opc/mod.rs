//! The Office Open XML packaging (OPC) engine: a zip of parts, format-neutral.
//!
//! [`Package`] is the shared core every OOXML format (DOCX, and, ahead, XLSX,
//! PPTX) builds on. A format supplies a [`PartClassifier`] that assigns each
//! part a [`PartRole`]; the engine acts on the role alone, so it never needs to
//! know one format's part schema from another's. The engine extracts the
//! redactable text of every text-bearing part (each block addressed by its part
//! and an exact byte span) and rewrites those spans back into a byte-faithful
//! package.

mod block;
pub(crate) mod check;
pub(crate) mod names;
pub(crate) mod package;
pub(crate) mod props;
pub(crate) mod sanitize;
pub(crate) mod schema;
pub(crate) mod xml;

use std::borrow::Cow;
use std::collections::HashMap;

use bytes::Bytes;
#[cfg(test)]
use elide_core::content::{ContentClass, EffectiveContentPolicy, HiddenContentPolicy};
use elide_core::{Error, Result};
use quick_xml::escape::{EscapeError, resolve_xml_entity, unescape_with};

pub(crate) use self::block::{
    Block, Embedding, Extraction, Issue, PartReplacement, Replacement, Unit,
};
pub(crate) use self::names::Names;
use self::package::archive::{self, RawPart};
use self::package::content_types::{ContentType, ContentTypes};
use self::package::index::Index;
pub(crate) use self::package::kind::PartKind;
pub(crate) use self::package::part::{PartClassifier, PartPath, PartRole};
use self::package::store::{Markup, StoredPart};
pub(crate) use self::xml::attributes::{
    HiddenAttributes, Holds, NEUTRAL_DATE, Ns, TextAttribute, UnitKind,
};

/// The resolved policy that keeps `classes`, scanned, and strips every other
/// hidden class.
#[cfg(test)]
pub(crate) fn keeping(classes: &[ContentClass]) -> EffectiveContentPolicy {
    HiddenContentPolicy::scanning(classes.iter().copied()).resolve(|_| true)
}

/// A part's XML failing to read, as `e` says.
pub(crate) fn malformed_xml(e: impl std::fmt::Display) -> Error {
    Error::malformed(format!("malformed part XML: {e}"))
}

/// The part `path`'s XML failing to read.
pub(crate) fn malformed_part(path: impl std::fmt::Display) -> Error {
    Error::malformed(format!("part `{path}` malformed XML"))
}

/// `raw` text with its references resolved as XML resolves them: character
/// references and the five predefined entities (`amp`, `lt`, `gt`, `quot`,
/// `apos`). Any other named entity does not decode.
///
/// quick-xml's own `unescape` also resolves the HTML entities (`&eacute;`) when
/// its `escape-html` feature is on, which a build unifies in from any crate
/// that enables it; this decodes the same way whatever the build.
///
/// # Errors
///
/// [`EscapeError`] if a reference does not decode.
pub(crate) fn unescape(raw: &str) -> std::result::Result<Cow<'_, str>, EscapeError> {
    unescape_with(raw, resolve_xml_entity)
}

/// The attribute value written `raw` (inside its quotes) as XML reads it (XML
/// 1.0 §3.3.3, for an attribute of no declared type): a literal tab, line feed,
/// or carriage return (a CR-LF pair as one) read as a space, and every
/// reference decoded, a character reference to whitespace kept as that
/// character.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if a reference does not decode.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(crate) fn attribute_value(raw: &str) -> Result<Cow<'_, str>> {
    let malformed = |e: EscapeError| Error::malformed(format!("malformed attribute value: {e}"));
    if !raw.contains(['\t', '\n', '\r']) {
        return unescape(raw).map_err(malformed);
    }
    let spaced = raw.replace("\r\n", " ").replace(['\t', '\n', '\r'], " ");
    let value = unescape(&spaced).map_err(malformed)?.into_owned();
    Ok(Cow::Owned(value))
}

/// An opened OOXML package: every part read once and classified, ready to
/// [`extract`] the text of every text-bearing part or [`rewrite_with_parts`]
/// them back to bytes.
///
/// Open a document once and reuse it for both operations; the package is parsed
/// a single time.
///
/// [`extract`]: Package::extract
/// [`rewrite_with_parts`]: Package::rewrite_with_parts
#[derive(Debug, Clone)]
pub(crate) struct Package {
    /// Every package part, in archive order.
    parts: Vec<StoredPart>,
    /// Where each part sits in [`parts`](Self::parts).
    positions: HashMap<PartPath, usize>,
    /// The content-types manifest, which types every part.
    content_types: ContentTypes,
    /// The format's names, fitted to their rules when redacted.
    names: &'static Names,
    /// The original archive bytes, retained so [`rewrite_with_parts`] can copy
    /// an untouched part's already-compressed data straight through instead of
    /// inflating and re-deflating it.
    ///
    /// Bounded by the same open-time caps as the parts: deflate does not expand
    /// content, so the compressed archive is within the package cap (plus small
    /// per-entry zip overhead) of the decompressed parts already retained. It
    /// adds at most a second copy of the already-in-memory input, never an
    /// unbounded allocation.
    ///
    /// [`rewrite_with_parts`]: Self::rewrite_with_parts
    source: Bytes,
}

impl Package {
    /// Open a package from its bytes, reading and classifying every part (by
    /// its content type) and tagging it with the role `classifier` assigns its
    /// kind.
    ///
    /// This is the neutral open: it validates the zip and reads every part, but
    /// applies no format-specific structural requirement (e.g. "a main part
    /// must exist"), a format facade layers that on top.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the bytes are not a readable zip, the
    /// content-types manifest or a relationships part is unreadable, a part is
    /// unreadable, or a part exceeds the size cap.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn open(document: &[u8], classifier: &dyn PartClassifier) -> Result<Self> {
        let index = Index::read(document)?;
        let parts: Vec<StoredPart> = index
            .parts
            .iter()
            .map(|RawPart { path, bytes }| {
                let kind = index.kind(path);
                let markup = if index.is_xml(path) {
                    Markup::Xml(classifier.text_attributes())
                } else {
                    Markup::Opaque
                };
                StoredPart::new(
                    path.clone(),
                    kind,
                    classifier.role(kind),
                    bytes.clone(),
                    markup,
                )
            })
            .collect();
        let positions = parts
            .iter()
            .enumerate()
            .map(|(at, part)| (part.path().clone(), at))
            .collect();
        Ok(Self {
            parts,
            positions,
            content_types: index.content_types,
            names: classifier.names(),
            source: Bytes::copy_from_slice(document),
        })
    }

    /// Whether the package contains a part of `kind`, so a facade can enforce a
    /// format's required part (e.g. a Word document must have its main part).
    #[must_use]
    pub(crate) fn contains_kind(&self, kind: PartKind) -> bool {
        self.parts.iter().any(|p| p.kind() == kind)
    }

    /// The part at `path`; part names compare ASCII case-insensitively, as OPC
    /// requires.
    fn part(&self, path: &str) -> Option<&StoredPart> {
        let at = self.positions.get(&PartPath::from(path))?;
        Some(&self.parts[*at])
    }

    /// The content type the manifest names for the part at `path`, if the
    /// package has that part.
    pub(crate) fn content_type(&self, path: impl AsRef<str>) -> Option<&ContentType> {
        let part = self.part(path.as_ref())?;
        self.content_types.of(part.path())
    }

    /// Whether the package contains a part at `path`.
    #[must_use]
    pub(crate) fn contains_part(&self, path: impl AsRef<str>) -> bool {
        self.part(path.as_ref()).is_some()
    }

    /// The role of the part at `path`, or `None` when the package has no such
    /// part.
    #[must_use]
    pub(crate) fn role_of(&self, path: impl AsRef<str>) -> Option<PartRole> {
        self.part(path.as_ref()).map(StoredPart::role)
    }

    /// The raw bytes of the part at `path`, or `None` when the package has no
    /// such part. A cheap ref-counted share of the retained buffer, so a facade
    /// can parse a part's own structure (e.g. XLSX reading its shared-string
    /// table and sheet cells) before deciding what to redact.
    #[must_use]
    pub(crate) fn part_bytes(&self, path: impl AsRef<str>) -> Option<Bytes> {
        self.part(path.as_ref()).map(StoredPart::bytes)
    }

    /// Extract the redactable text and embedded media of the package.
    ///
    /// Each [`Block`] is addressed by its part and an exact byte span into that
    /// part's XML; each [`Embedding`] by its part. Structure and property parts
    /// are carried through untouched. Extraction is partial-success: a text
    /// part that cannot be parsed is recorded in [`issues`] rather than failing
    /// the whole document.
    ///
    /// [`issues`]: Extraction::issues
    #[must_use]
    pub(crate) fn extract(&self) -> Extraction {
        let mut blocks = Vec::new();
        let mut issues = Vec::new();
        let mut units = HashMap::new();
        for part in &self.parts {
            if part.is_text() {
                // Partial-success: a part that fails to parse yields no blocks
                // and is recorded as an issue rather than failing the whole
                // extraction.
                match part.text_blocks() {
                    Ok((part_blocks, part_units)) => {
                        blocks.extend(part_blocks);
                        if !part_units.is_empty() {
                            units.insert(part.path().clone(), part_units);
                        }
                    }
                    Err(kind) => issues.push(Issue {
                        part: part.path().clone(),
                        kind,
                    }),
                }
            }
        }
        Extraction {
            blocks,
            embeddings: self.embeddings(),
            issues,
            units,
        }
    }

    /// The binary embeddings (images, media, embedded objects) the classifier
    /// surfaces for redaction, each addressed by its part.
    pub(crate) fn embeddings(&self) -> Vec<Embedding> {
        self.parts
            .iter()
            .filter_map(|part| match part.role() {
                PartRole::Binary(kind) => Some(Embedding {
                    part: part.path().clone(),
                    kind,
                    bytes: part.bytes(),
                }),
                _ => None,
            })
            .collect()
    }

    /// The text of the part at `path` with `replacements` spliced in, for a
    /// facade that rewrites the part further before handing it back whole.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Processing`] if the package has no such text part or a
    /// replacement does not land on one of its text spans.
    ///
    /// [`ErrorKind::Processing`]: elide_core::ErrorKind::Processing
    pub(crate) fn splice_part(
        &self,
        path: &PartPath,
        replacements: &[&Replacement],
    ) -> Result<String> {
        let part = self
            .part(path.as_str())
            .filter(|part| part.is_text())
            .ok_or_else(|| {
                Error::processing(format!("replacement names non-text part `{path}`"))
            })?;
        part.splice(replacements)
    }

    /// Rewrite text `replacements` *and* replace binary `parts` (each a part
    /// path mapped to its new bytes), re-packing every other part
    /// byte-for-byte.
    ///
    /// **Fail-closed:** an out-of-bounds, overlapping, or mid-character
    /// replacement, or a replacement or [`PartReplacement`] naming a part not
    /// in the package, refuses the whole rewrite rather than emitting a
    /// partially-redacted document.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Processing`] if a replacement can't be applied.
    ///
    /// [`ErrorKind::Processing`]: elide_core::ErrorKind::Processing
    pub(crate) fn rewrite_with_parts(
        &self,
        replacements: &[Replacement],
        parts: &[PartReplacement],
    ) -> Result<Vec<u8>> {
        let replacements = self.fit_names(replacements)?;
        self.rewrite_fitted(&replacements, parts)
    }

    /// `replacements` with each one landing in a name of the format folded into
    /// a replacement of the whole name fitted to its rules, and the references
    /// to a renamed name rewritten (see [`names`]).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if a text part is not UTF-8 or well-formed
    /// XML.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn fit_names(&self, replacements: &[Replacement]) -> Result<Vec<Replacement>> {
        let texts = self
            .parts
            .iter()
            .filter(|part| part.is_text() && part.role() != PartRole::RelationshipTargets)
            .map(|part| Ok((part.path(), part.utf8_or_malformed()?)))
            .collect::<Result<Vec<_>>>()?;
        names::fit_names(self.names, texts.iter().copied(), replacements)
    }

    /// [`rewrite_with_parts`] with the names already fitted.
    ///
    /// [`rewrite_with_parts`]: Self::rewrite_with_parts
    pub(crate) fn rewrite_fitted(
        &self,
        replacements: &[Replacement],
        parts: &[PartReplacement],
    ) -> Result<Vec<u8>> {
        // Group text replacements by part, validating each names an existing
        // text-bearing part.
        let mut by_part: HashMap<&PartPath, Vec<&Replacement>> = HashMap::new();
        for r in replacements {
            let Some(part) = self.part(r.part.as_str()) else {
                return Err(Error::processing(format!(
                    "replacement names unknown part `{}`",
                    r.part
                )));
            };
            if !part.is_text() {
                return Err(Error::processing(format!(
                    "replacement names non-text part `{}`",
                    r.part
                )));
            }
            by_part.entry(&r.part).or_default().push(r);
        }

        // Index whole-part replacements, validating each names an existing part
        // whose role admits a whole replacement and that is not already targeted
        // by a text splice.
        let mut part_bytes: HashMap<&PartPath, &[u8]> = HashMap::new();
        for pr in parts {
            let Some(part) = self.part(pr.part.as_str()) else {
                return Err(Error::processing(format!(
                    "part replacement names unknown part `{}`",
                    pr.part
                )));
            };
            // A whole-part replacement may only overwrite a part whose role
            // admits it: a binary embedding, a property part, or a cell part.
            // Refusing every other role closes the hole where redacted bytes
            // could overwrite the main part, styles, the theme, the content-types
            // manifest, or splice a text part out of band.
            if !part.role().is_whole_part_replaceable() {
                return Err(Error::processing(format!(
                    "part replacement targets non-redactable part `{}`",
                    pr.part
                )));
            }
            if by_part.contains_key(&pr.part) {
                return Err(Error::processing(format!(
                    "part `{}` has both a text splice and a binary replacement",
                    pr.part
                )));
            }
            part_bytes.insert(&pr.part, &pr.bytes);
        }

        // Re-pack in archive order: a changed part (spliced text or replaced
        // bytes) is re-deflated; an untouched part is copied straight from the
        // source with its data still compressed, no inflate/deflate round-trip.
        let mut spliced: HashMap<&PartPath, String> = HashMap::new();
        for part in &self.parts {
            if let Some(edits) = by_part.get(part.path()) {
                spliced.insert(part.path(), part.splice(edits)?);
            }
        }
        let entries = self.parts.iter().map(|part| {
            let path = part.path();
            let bytes = match spliced.get(path) {
                Some(text) => Some(text.as_bytes()),
                None => part_bytes.get(path).copied(),
            };
            match bytes {
                Some(bytes) => archive::Entry::Changed(path, bytes),
                None => archive::Entry::Unchanged(path),
            }
        });
        archive::write(&self.source, entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::pack_typed;

    #[test]
    fn an_attribute_value_reads_as_xml_normalizes_it() {
        assert_eq!(
            attribute_value("Jane\tRoe\r\nand\nco").unwrap(),
            "Jane Roe and co"
        );
        // A reference to whitespace is that character, not a space.
        assert_eq!(attribute_value("a&#10;b&amp;c").unwrap(), "a\nb&c");
        assert!(matches!(
            attribute_value("plain").unwrap(),
            Cow::Borrowed("plain")
        ));
        assert!(attribute_value("a&unknown;").is_err());
        assert!(attribute_value("a\n&unknown;").is_err());
    }

    /// Only XML's five named entities decode, whatever quick-xml features the
    /// build unifies: an HTML one (`&eacute;`) is as unknown as any other.
    #[test]
    fn an_html_entity_does_not_decode() {
        assert_eq!(unescape("&lt;&amp;&gt;&quot;&apos;").unwrap(), "<&>\"'");
        assert_eq!(unescape("Jos&#233;").unwrap(), "José");
        for html in ["Jos&eacute;", "a&nbsp;b", "&copy;"] {
            assert!(unescape(html).is_err(), "{html}");
            assert!(attribute_value(html).is_err(), "{html}");
        }
    }

    /// A classifier that makes the main part text, an image binary, and the
    /// rest structure, so every replacement guard can be exercised.
    struct TestClassifier;

    impl PartClassifier for TestClassifier {
        fn role(&self, kind: PartKind) -> PartRole {
            match kind {
                PartKind::Main => PartRole::ElementText,
                PartKind::Embedding(kind) => PartRole::Binary(kind),
                _ => PartRole::Structure,
            }
        }
    }

    /// A package of a main text part, a style part, and an image, with its
    /// content-types manifest.
    fn package() -> Vec<u8> {
        pack_typed(&[
            (
                "doc/text.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
                b"<t>hi</t>",
            ),
            (
                "styles.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
                b"<styles/>",
            ),
            ("media/image1.png", "image/png", b"\x89PNG original"),
        ])
    }

    #[test]
    fn a_part_replacement_targeting_structure_or_text_is_refused() {
        let package = Package::open(&package(), &TestClassifier).unwrap();
        // Neither a structure part nor the main text part may be overwritten
        // wholesale, so redacted bytes can't replace the package's structure.
        for path in ["styles.xml", "doc/text.xml", "[Content_Types].xml"] {
            let replacement = PartReplacement::new(PartPath::from(path), b"<evil/>".to_vec());
            assert!(
                package.rewrite_with_parts(&[], &[replacement]).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn a_part_replacement_on_a_binary_part_is_accepted() {
        let package = Package::open(&package(), &TestClassifier).unwrap();
        let replacement = PartReplacement::new(
            PartPath::from("media/image1.png"),
            b"\x89PNG redacted".to_vec(),
        );
        let out = package.rewrite_with_parts(&[], &[replacement]).unwrap();
        let repacked = Package::open(&out, &TestClassifier).unwrap();
        assert_eq!(
            repacked.part_bytes("media/image1.png").unwrap().as_ref(),
            b"\x89PNG redacted"
        );
    }

    #[test]
    fn parts_are_classified_by_content_type() {
        let package = Package::open(&package(), &TestClassifier).unwrap();
        assert!(package.contains_kind(PartKind::Main));
        let extraction = package.extract();
        assert_eq!(extraction.blocks.len(), 1);
        assert_eq!(extraction.embeddings.len(), 1);
    }
}
