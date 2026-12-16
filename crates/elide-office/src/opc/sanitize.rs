//! Remove an OOXML package's hidden content before its text is extracted.
//!
//! The check of an encoded package lives in [`check`].
//!
//! Every part is classified by its content type ([`PartKind`]) and handled by
//! kind, each kind of hidden content stripped unless the resolved policy keeps
//! its [`ContentKind`]:
//!
//! - **Properties**: the document properties are stripped unless kept, and
//!   then keep only what their fields read ([`UnsurfacedProperties`]); custom
//!   XML is not surfaced for detection, so it is stripped whatever the policy.
//! - **Comments** and their authors are stripped unless kept, and a format's
//!   tracked revisions and comment anchors are resolved in its stories by the
//!   format's element edits, under the policy for each. A workbook's revision
//!   log is never extracted, so it is stripped whatever the policy.
//! - **Always removed**: the thumbnail, active content (macros, ActiveX, web
//!   extensions), links to external data, printer settings, signatures, and
//!   application-private data; every external relationship but a hyperlink;
//!   and, in every kept part, XML comments.
//! - **The manifest and the relationships parts** keep only their OPC
//!   vocabulary ([`package_xml`]): their entries with the entries' own
//!   attributes, and namespace declarations.
//! - **Refused**: a part the table does not recognize, or one it recognizes but
//!   cannot redact.
//! - **Without a schema**: a kept XML part whose content type names no root
//!   element of the schemas this crate holds cannot be rebuilt, so it is
//!   removed as [`ApplicationData`]. Every kind classified today has one.
//!
//! Removing a part removes every relationship that targets it, and every
//! element that names a removed relationship, so no reference dangles. The
//! format's element edits then strip what hides inside the parts that stay,
//! recorded by what it is: revision marks, comment anchors, editor
//! fingerprints. Last, each kept XML part but the manifest, the relationships,
//! and the properties is rebuilt from its schema ([`schema`]): an element or
//! attribute its parent's type does not allow, an extension (but for one
//! referencing a kept part), and markup compatibility's choices go, so nothing
//! the schema does not name ships.
//!
//! [`check`]: super::check
//! [`ApplicationData`]: ContentKind::ApplicationData

use std::collections::{HashMap, HashSet};

use elide_codec::extract::OffsetMap;
use elide_codec::{LocalId, StrippedContent};
use elide_core::content::{ContentKind, EffectiveContentPolicy};
use elide_core::{Error, Result};

use crate::opc::PartClassifier;
use crate::opc::package::archive::{self, Entry, RawPart};
use crate::opc::package::index::{Index, text};
use crate::opc::package::kind::PartKind;
use crate::opc::package::package_xml::{self, DropEntries, PackageMarkup, PackageText, Vocabulary};
use crate::opc::package::part::PartPath;
use crate::opc::package::relationships::{self, HYPERLINK};
use crate::opc::props::strip::UnsurfacedProperties;
use crate::opc::schema::{self, Root};
use crate::opc::xml::edit::{self, Edit, Spliced, XmlComments};
use crate::opc::xml::references::References;

/// A list of element edits, each naming the hidden content it removes through
/// [`Edit::content`].
pub(crate) type Edits<'a> = Vec<&'a dyn Edit>;

/// The element edits of each part, by its path.
pub(crate) type PartEdits<'a> = HashMap<PartPath, Vec<Box<dyn Edit + 'a>>>;

/// A list of element edits, each under its [`Gate`].
pub(crate) type Gated = &'static [(Gate, &'static dyn Edit)];

/// When a removal of hidden content happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gate {
    /// Whatever the policy.
    Always,
    /// Unless the policy keeps what it removes.
    UnlessKept,
}

impl Gate {
    /// Whether a removal of `content` under this gate happens under `policy`.
    fn applies(self, content: Option<ContentKind>, policy: EffectiveContentPolicy) -> bool {
        self == Self::Always || content.is_none_or(|content| !policy.keeps(content))
    }
}

/// A format's part of the sanitizing: the element edits it applies to the parts
/// that stay. A sanitizer is a [`PartClassifier`] too, so checking an encoded
/// package knows which parts the format extracts text from.
pub(crate) trait Sanitizer: PartClassifier {
    /// The element edits for a kept XML part of `kind`.
    fn edits(&self, kind: PartKind) -> Gated;
}

/// Where the bytes of each part a sanitizing changed came from: the map from
/// the part as it ships back onto the part as given. A part not here is as
/// given.
#[derive(Debug, Default)]
pub(crate) struct Origins(HashMap<PartPath, OffsetMap>);

impl Origins {
    /// Record that `part` ships as `map` maps it onto the part as given.
    fn insert(&mut self, part: PartPath, map: OffsetMap) {
        self.0.insert(part, map);
    }

    /// The map of `part`, when the sanitizing changed it.
    pub(crate) fn of(&self, part: &str) -> Option<&OffsetMap> {
        self.0.get(&PartPath::from(part))
    }
}

/// A package with its hidden content removed.
#[derive(Debug)]
pub(crate) struct Sanitized {
    /// The new bytes, or `None` when nothing changed.
    pub(crate) bytes: Option<Vec<u8>>,
    /// The record of what was removed, each item at the part it was removed
    /// from or with.
    pub(crate) stripped: StrippedContent,
    /// Where the bytes of each changed part came from.
    pub(crate) origins: Origins,
}

impl Sanitized {
    /// The package `document` with its hidden content removed under `policy`
    /// and `sanitizer`'s edits, and the record of what was removed.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the package cannot be read, or holds a
    /// part this crate does not recognize or cannot redact.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn new(
        document: &[u8],
        policy: EffectiveContentPolicy,
        sanitizer: &dyn Sanitizer,
    ) -> Result<Self> {
        let index = Index::read(document)?;
        let mut stripped = StrippedContent::new();

        // Decide each part's fate by its kind, in package order, so a refusal
        // names the same part every time.
        let classified: Vec<(&PartPath, PartKind)> = index
            .parts
            .iter()
            .map(|part| &part.path)
            .filter(|path| !path.is_content_types() && !path.is_relationships())
            .map(|path| (path, index.kind(path)))
            .collect();
        let kinds: HashMap<&PartPath, PartKind> = classified.iter().copied().collect();
        let mut gone: HashSet<PartPath> = HashSet::new();
        let mut roots: HashMap<PartPath, Root> = HashMap::new();
        for &(path, kind) in &classified {
            match fate(kind) {
                Fate::Remove(content, gate) if gate.applies(Some(content), policy) => {
                    stripped.record(content, Some(local_id(path)), 1);
                    gone.insert(path.clone());
                    continue;
                }
                Fate::Refuse(reason) => {
                    return Err(Error::malformed(format!("part `{path}` {reason}")));
                }
                Fate::Keep | Fate::Remove(..) => {}
            }
            if !index.is_xml(path) || !rebuilt(kind) {
                continue;
            }
            // A part no schema here describes cannot be rebuilt, so it goes.
            match index.content_type(path).and_then(schema::root) {
                Some(root) => {
                    roots.insert(path.clone(), root);
                }
                None => {
                    stripped.record(ContentKind::ApplicationData, Some(local_id(path)), 1);
                    gone.insert(path.clone());
                }
            }
        }

        let edits = |path: &PartPath| -> Edits<'_> {
            let kind = kinds[path];
            let edits = sanitizer.edits(kind).iter();
            let edits = edits.filter(|(gate, edit)| gate.applies(edit.content(), policy));
            // A kept property part keeps only the fields detection sees.
            let properties =
                (kind == PartKind::Properties).then_some(&UnsurfacedProperties as &dyn Edit);
            edits.map(|&(_, edit)| edit).chain(properties).collect()
        };
        let plan = Plan {
            gone,
            roots,
            edits: &edits,
        };
        let (bytes, origins) = Repack::new(document, &index, plan).run(&mut stripped)?;
        Ok(Self {
            bytes,
            stripped,
            origins,
        })
    }
}

/// The package `document`, read as `index`, with `parts` removed, along with
/// every relationship that targets one and every element that names such a
/// relationship, and with `edits` applied to the parts that stay, or `None`
/// when nothing changes. What goes is a redaction's, not hidden content, so
/// none of it is recorded.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if the package cannot be read or repacked.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(crate) fn remove_parts(
    document: &[u8],
    index: &Index,
    parts: HashSet<PartPath>,
    edits: &PartEdits<'_>,
) -> Result<Option<Vec<u8>>> {
    let edits = |path: &PartPath| -> Edits<'_> {
        edits.get(path).map_or_else(Vec::new, |edits| {
            edits
                .iter()
                .map(|edit| edit.as_ref() as &dyn Edit)
                .collect()
        })
    };
    let plan = Plan {
        gone: parts,
        roots: HashMap::new(),
        edits: &edits,
    };
    let (bytes, _) = Repack::new(document, index, plan).run(&mut StrippedContent::new())?;
    Ok(bytes)
}

/// What a [`Repack`] does to the package.
struct Plan<'a> {
    /// The parts removed.
    gone: HashSet<PartPath>,
    /// The root of each kept XML part rebuilt from its schema.
    roots: HashMap<PartPath, Root>,
    /// The element edits for each kept XML part, by its path.
    edits: &'a dyn Fn(&PartPath) -> Edits<'a>,
}

/// The ids of the relationships dropped from each relationships part, by its
/// path.
type Dropped = HashMap<PartPath, HashSet<String>>;

/// A repack of `document` by its [`Plan`]: a removed part's own relationships
/// go with it, every relationship that targets a removed part or leaves the
/// package other than as a hyperlink is dropped from its source, the manifest
/// and relationships parts are cut to their OPC vocabulary, and every kept XML
/// part gets its element edits plus the removal of the elements naming a
/// dropped relationship, and is then rebuilt from its schema when the plan
/// names its root.
struct Repack<'a> {
    document: &'a [u8],
    index: &'a Index,
    plan: Plan<'a>,
    /// The relationships dropped, once [`run`] has worked them out.
    ///
    /// [`run`]: Self::run
    dropped: Dropped,
}

impl<'a> Repack<'a> {
    fn new(document: &'a [u8], index: &'a Index, plan: Plan<'a>) -> Self {
        Self {
            document,
            index,
            plan,
            dropped: Dropped::new(),
        }
    }

    /// The repacked package, or `None` when nothing changes, and where the
    /// bytes of each changed part came from. Each external relationship
    /// dropped, each element edit, and each removal of the rebuild is recorded
    /// in `stripped`.
    fn run(mut self, stripped: &mut StrippedContent) -> Result<(Option<Vec<u8>>, Origins)> {
        self.dropped = self.drop_relationships(stripped);

        // Rewrite every kept part that changes: the manifest and the
        // relationships parts that lost entries or carry more than their
        // vocabulary, and the XML parts with element edits or references to
        // dropped relationships.
        let mut changed: HashMap<PartPath, Vec<u8>> = HashMap::new();
        let mut origins = Origins::default();
        for part in &self.index.parts {
            if self.plan.gone.contains(&part.path) {
                continue;
            }
            let edited = match package_xml::vocabulary_of(&part.path) {
                Some(vocabulary) => self.edit_package_part(part, vocabulary, stripped)?,
                None => self.edit_kept_part(part, stripped)?,
            };
            if let Some(Spliced { text, map }) = edited.changed {
                changed.insert(part.path.clone(), text.into_bytes());
                origins.insert(part.path.clone(), map);
            }
        }

        if self.plan.gone.is_empty() && changed.is_empty() {
            return Ok((None, origins));
        }
        let entries = self
            .index
            .parts
            .iter()
            .map(|part| &part.path)
            .filter(|path| !self.plan.gone.contains(*path))
            .map(|path| match changed.get(path) {
                Some(bytes) => Entry::Changed(path, bytes),
                None => Entry::Unchanged(path),
            });
        let bytes = archive::write(self.document, entries)?;
        Ok((Some(bytes), origins))
    }

    /// The relationships dropped from each relationships part: every one that
    /// targets a removed part, and every external one but a hyperlink, each of
    /// those recorded in `stripped`. A removed part's own relationships part is
    /// removed with it.
    fn drop_relationships(&mut self, stripped: &mut StrippedContent) -> Dropped {
        let mut dropped = Dropped::new();
        for (rels_path, rels) in &self.index.relationships {
            let source = rels.source.as_ref();
            if source.is_some_and(|source| self.plan.gone.contains(source)) {
                self.plan.gone.insert(rels_path.clone());
                continue;
            }
            for rel in &rels.relationships {
                let drop = match rel.target_part(source) {
                    Some(target) => self.plan.gone.contains(&target),
                    None => {
                        let hidden = rel.rel_type != HYPERLINK;
                        if hidden {
                            stripped.record(ContentKind::Link, source.map(local_id), 1);
                        }
                        hidden
                    }
                };
                if drop {
                    dropped
                        .entry(rels_path.clone())
                        .or_default()
                        .insert(rel.id.clone());
                }
            }
        }
        dropped
    }

    /// The kept manifest or relationships `part` without its removed entries,
    /// cut to its `vocabulary`.
    fn edit_package_part<'p>(
        &self,
        part: &'p RawPart,
        vocabulary: &'static Vocabulary,
        stripped: &mut StrippedContent,
    ) -> Result<EditedPart<'p>> {
        let path = &part.path;
        let overrides = (path.is_content_types() && !self.plan.gone.is_empty())
            .then_some(DropEntries::Overrides(&self.plan.gone));
        let relationships = self.dropped.get(path).map(DropEntries::Relationships);
        let allowlist = PackageMarkup(vocabulary);
        let mut edits: Edits<'_> = Vec::new();
        if let Some(overrides) = &overrides {
            edits.push(overrides);
        }
        if let Some(relationships) = &relationships {
            edits.push(relationships);
        }
        edits.extend([&XmlComments as &dyn Edit, &allowlist, &PackageText]);
        EditedPart::new(part).apply(edits, stripped)
    }

    /// The kept `part` with its element edits and the removal of the elements
    /// naming a dropped relationship applied, then rebuilt from its schema when
    /// the plan names its root.
    fn edit_kept_part<'p>(
        &self,
        part: &'p RawPart,
        stripped: &mut StrippedContent,
    ) -> Result<EditedPart<'p>> {
        let RawPart { path, bytes } = part;
        let xml = self.index.is_xml(path);
        if xml {
            edit::check(text(path, bytes)?)?;
        }
        let references = self
            .dropped
            .get(&relationships::rels_of(path))
            .map(References::dropping);
        let mut part_edits = if xml {
            (self.plan.edits)(path)
        } else {
            Vec::new()
        };
        if let Some(references) = &references {
            part_edits.push(references);
        }
        if xml {
            part_edits.push(&XmlComments);
        }
        let mut edited = EditedPart::new(part).apply(part_edits, stripped)?;
        if let Some(&root) = self.plan.roots.get(path) {
            edited = edited.rebuild(root, stripped)?;
        }
        Ok(edited)
    }
}

/// What happens to a part of a given kind.
enum Fate {
    /// The part stays.
    Keep,
    /// The part is removed under its gate, as the hidden content it is.
    Remove(ContentKind, Gate),
    /// The document is refused, for this reason.
    Refuse(&'static str),
}

/// What happens to a part of `kind`.
fn fate(kind: PartKind) -> Fate {
    match kind {
        PartKind::Properties => Fate::Remove(ContentKind::Properties, Gate::UnlessKept),
        // Custom XML is any schema at all, whose attribute values the text
        // reader does not read, so it is stripped whatever the policy.
        PartKind::CustomXml => Fate::Remove(ContentKind::CustomData, Gate::Always),
        PartKind::Comments | PartKind::CommentAuthors => {
            Fate::Remove(ContentKind::Comment, Gate::UnlessKept)
        }
        // A workbook's revision log is never extracted, so it is stripped
        // whatever the policy.
        PartKind::Revisions => Fate::Remove(ContentKind::Revision, Gate::Always),
        PartKind::Hidden(content) => Fate::Remove(content, Gate::Always),
        PartKind::Unsupported => Fate::Refuse("is not supported for redaction"),
        PartKind::Unknown => Fate::Refuse("has a content type this crate does not recognize"),
        _ => Fate::Keep,
    }
}

/// A kept XML part being edited: the part, and, once something has changed
/// it, what it reads as and the map from that onto the part as given.
struct EditedPart<'a> {
    part: &'a RawPart,
    changed: Option<Spliced>,
}

impl<'a> EditedPart<'a> {
    fn new(part: &'a RawPart) -> Self {
        Self {
            part,
            changed: None,
        }
    }

    /// What the part reads as now.
    fn source(&self) -> Result<&str> {
        match &self.changed {
            Some(changed) => Ok(&changed.text),
            None => text(&self.part.path, &self.part.bytes),
        }
    }

    /// The part as `spliced` changed it, its map carried on onto the part as
    /// given.
    fn change(&mut self, mut spliced: Spliced) {
        if let Some(before) = self.changed.take() {
            spliced.map = before.map.compose(&spliced.map);
        }
        self.changed = Some(spliced);
    }

    /// The part with `edits` applied in turn, each recording in `stripped` what
    /// it removed.
    fn apply(mut self, edits: Edits<'_>, stripped: &mut StrippedContent) -> Result<Self> {
        for edit in edits {
            if let Some(edited) = edit.apply(self.source()?)? {
                if let Some(content) = edit.content() {
                    stripped.record(content, Some(local_id(&self.part.path)), edited.count);
                }
                self.change(edited.spliced);
            }
        }
        Ok(self)
    }

    /// The part rebuilt from its schema with `root`, recording in `stripped`
    /// what was left out; unchanged when the rebuild leaves nothing out.
    fn rebuild(mut self, root: Root, stripped: &mut StrippedContent) -> Result<Self> {
        let Some(rebuilt) = schema::rebuild(self.source()?, root)? else {
            return Ok(self);
        };
        for (content, count) in rebuilt.removed {
            stripped.record(content, Some(local_id(&self.part.path)), count);
        }
        self.change(rebuilt.spliced);
        Ok(self)
    }
}

/// Whether a kept part of `kind` is rebuilt from its schema. The manifest and
/// relationships parts are written by their own readers, a property part keeps
/// only the fields detection surfaces, and an embedding (an SVG image is XML)
/// is surfaced as a blob of its own format.
pub(crate) fn rebuilt(kind: PartKind) -> bool {
    !matches!(
        kind,
        PartKind::Relationships
            | PartKind::Properties
            | PartKind::CustomXml
            | PartKind::Embedding(_)
            | PartKind::Font
    )
}

/// Every kind `sanitizer` removes only unless the policy keeps it: of a part
/// of a kind it keeps, and of its element edits.
#[cfg(test)]
pub(crate) fn kept_kinds(sanitizer: &dyn Sanitizer) -> HashSet<ContentKind> {
    let parts = [
        PartKind::Main,
        PartKind::Story,
        PartKind::Chart,
        PartKind::Diagram,
        PartKind::Drawing,
        PartKind::Comments,
        PartKind::CommentAuthors,
        PartKind::Revisions,
        PartKind::Relationships,
        PartKind::Properties,
        PartKind::CustomXml,
        PartKind::Font,
        PartKind::Structure,
    ];
    let mut kinds = HashSet::new();
    for part in parts {
        if let Fate::Remove(content, Gate::UnlessKept) = fate(part) {
            kinds.insert(content);
        }
        let edits = sanitizer.edits(part).iter();
        let gated = edits.filter(|(gate, _)| *gate == Gate::UnlessKept);
        kinds.extend(gated.filter_map(|(_, edit)| edit.content()));
    }
    kinds
}

/// The container-local id of the package part `path`, the place a record entry
/// names.
fn local_id(path: &PartPath) -> LocalId {
    LocalId::new(path.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use elide_core::content::{ContentDisposition, ContentKind, HiddenContentPolicy};

    use super::*;
    use crate::docx::WordFormat;
    use crate::opc::package::content_types::{ContentType, PML, SML, THREADED_COMMENTS, WML};
    use crate::opc::package::kind::Reached;
    use crate::test_util::pack_typed;

    /// Of two parts that are both refused, the error names the first in the
    /// package, every time.
    #[test]
    fn a_refusal_names_the_first_refused_part() {
        let package = pack_typed(&[
            (
                "vendor/first.xml",
                "application/x-vendor-first+xml",
                b"<a/>",
            ),
            (
                "vendor/second.xml",
                "application/x-vendor-second+xml",
                b"<b/>",
            ),
        ]);
        for _ in 0..32 {
            let error = Sanitized::new(&package, EffectiveContentPolicy::strip_all(), &WordFormat)
                .expect_err("an unrecognized part is refused");
            assert!(error.to_string().contains("first.xml"), "{error}");
        }
    }

    /// Every content type the classifier names, read from its own source so a
    /// new one cannot be missed: the `of_*` table each sits in, with the prefix
    /// that table strips.
    fn classified_content_types() -> Vec<String> {
        let source = include_str!("package/kind.rs");
        let tables = [
            ("fn of_media", ""),
            ("fn of_wordprocessing", WML),
            ("fn of_presentation", PML),
            ("fn of_spreadsheet", SML),
            ("fn of_shared", ""),
        ];
        let mut found = Vec::new();
        for (table, prefix) in tables {
            let start = source.find(table).expect(table);
            let body = &source[start..];
            let body = &body[..body[1..]
                .find("\n    fn ")
                .map_or(body.len(), |end| end + 1)];
            for literal in body.split('"').skip(1).step_by(2) {
                if literal.contains("xml") || literal.contains('/') {
                    found.push(format!("{prefix}{literal}"));
                }
            }
        }
        // The content types it names by constant.
        found.push(THREADED_COMMENTS.to_owned());
        found
    }

    /// A part kept and rebuilt needs a schema root, or it is dropped whole as
    /// application data: every kind kept has one.
    #[test]
    fn every_kept_xml_kind_has_a_schema_root() {
        let policy = HiddenContentPolicy::default()
            .with_kinds(ContentKind::METADATA, ContentDisposition::Scan)
            .with_kinds(ContentKind::COLLABORATION, ContentDisposition::Scan)
            .resolve(|_| true);
        let part = PartPath::from("word/part.xml");
        let mut rootless = Vec::new();
        for content_type in classified_content_types() {
            let content_type = ContentType::new(&content_type);
            let kind = PartKind::of(&part, Some(&content_type), Reached::default());
            let kept = match fate(kind) {
                Fate::Keep => true,
                Fate::Remove(content, gate) => !gate.applies(Some(content), policy),
                Fate::Refuse(_) => false,
            };
            let kept = kept && rebuilt(kind);
            if kept && content_type.is_xml() && schema::root(&content_type).is_none() {
                rootless.push(content_type.as_str().to_owned());
            }
        }
        assert!(
            rootless.is_empty(),
            "kept with no schema root: {rootless:?}"
        );
    }
}
