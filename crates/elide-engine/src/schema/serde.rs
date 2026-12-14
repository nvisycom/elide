//! The serde wire form for the analysis views.
//!
//! It holds the `Serialize` impls of [`Report`] and [`Artifacts`], and the seed
//! visitors that reconstruct them, and a [`Review`], from their
//! `{ parts: [..] }` wire shape. A [`PartEntity`]
//! serializes as one such part entry, `{ id, modality, entity }`, holding its
//! entity as the report writes it.
//!
//! The serialized report is the part-list
//! `{ id, source, parts: [ { id, modality, X } ] }` view a review layer
//! consumes: every part, the document's own content and every container part
//! within it, is one array entry, keyed by its [`PartId`] path (a segment
//! array, never string-joined, so a nested part can never collide with a
//! same-named part in another embedded document). Each entry is tagged with its
//! [`modality`] so the orchestrator can route it back on deserialization.
//! Reconstruction is driven by the [`Schema`]: the wire form drops the concrete
//! modality type, deserialization is not object-safe, so each group is buffered
//! and replayed through the per-modality parser resolved from the registry.
//!
//! All three share the same parts shape, `{ parts: [..] }` of
//! `{ id, modality, X }` entries, so one generic parts seed reads them,
//! parameterized by a [`Leaf`]: the entities of a [`Report`], the artifact of
//! an [`Artifacts`], or the edits of a [`Review`]. Each has its own seed for
//! the fields beside its parts. They differ at the leaf: the field name
//! (`entities` / `artifact`), which registry parser to run, and what an
//! *unregistered* modality means. For entities, an unregistered group is
//! skipped when empty (nothing to lose, matching how `analyze` ignores an
//! unmatched part) but a hard error when non-empty, its entities may carry
//! reviewer edits that silently dropping the group would lose, and an
//! absent/null `entities` field is likewise rejected. An artifact carries no
//! reviewer-editable state, so anything that reconstructs to nothing, an
//! unregistered modality, or an absent/null `artifact` field the modality's
//! artifact does not read from, is simply dropped, and a re-run re-enriches.
//!
//! [`Report`]: crate::report::Report
//! [`Artifacts`]: crate::report::Artifacts
//! [`PartEntity`]: crate::report::PartEntity
//! [`modality`]: elide_core::modality::Modality::NAME

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::marker::PhantomData;

use elide_core::audit::AuditDigest;
use elide_core::content::{ContentClass, HiddenContentPolicy};
use elide_core::entity::LabelRef;
use serde::de::{
    DeserializeSeed, Deserializer, Error as DeError, IgnoredAny, IntoDeserializer, MapAccess,
    SeqAccess, Visitor,
};
use serde::ser::{Serialize, Serializer};
use serde_value::Value;
use uuid::Uuid;

use super::registry::{ModalityEntry, Parser, Schema};
use crate::PartId;
use crate::report::{
    Analyzed, AppliedReport, ArtifactGroup, Artifacts, CharsetItem, CharsetRecord, Coverage,
    EntityGroup, ErasedEntity, ModalityTag, PartEntity, Report, ReportPart, StrippedItem,
    StrippedRecord, WalkRecord,
};
use crate::review::{EditGroup, Review};

/// A type-erased value (a part's entities or artifact) serialized through
/// erasure.
pub(crate) struct Erased<'a, T: ?Sized>(pub(crate) &'a T);

impl<T: erased_serde::Serialize + ?Sized> Serialize for Erased<'_, T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        erased_serde::serialize(self.0, s)
    }
}

/// One part of a report on the wire. `modality` tags which `Vec<Entity<M>>` the
/// entities parse back as; `class`, left out for the body, says what the
/// part's content is.
#[derive(serde::Serialize)]
struct PartEntry<'a> {
    id: &'a PartId,
    modality: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    class: Option<ContentClass>,
    entities: Erased<'a, dyn EntityGroup>,
}

/// A part's entity on the wire: the part it sits in, its modality, and the
/// entity as the report writes it.
#[derive(serde::Serialize)]
#[serde(rename = "PartEntity")]
struct PartEntityWire<'a> {
    id: &'a PartId,
    modality: &'static str,
    entity: Erased<'a, ErasedEntity<'a>>,
}

impl Serialize for PartEntity<'_> {
    /// Serialize to `{ id: [seg..], modality, entity }`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        PartEntityWire {
            id: self.part(),
            modality: self.modality(),
            entity: Erased(self.erased),
        }
        .serialize(serializer)
    }
}

/// One part of an artifact set on the wire. `modality` tags which `M::Artifact`
/// the artifact parses back as.
#[derive(serde::Serialize)]
struct ArtifactEntry<'a> {
    id: &'a PartId,
    modality: &'static str,
    artifact: Erased<'a, dyn ArtifactGroup>,
}

/// The whole report on the wire.
#[derive(serde::Serialize)]
#[serde(rename = "Report")]
struct ReportWire<'a> {
    id: Uuid,
    source: AuditDigest,
    policy: &'a HiddenContentPolicy,
    format: &'a str,
    engine: &'a str,
    in_scope: &'a [LabelRef],
    analyzed: &'a [Analyzed],
    parts: Vec<PartEntry<'a>>,
    stripped: Vec<StrippedItem>,
    /// Left out when every text part was read in UTF-8.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    charsets: Vec<CharsetItem>,
    unanalyzed: Vec<UnanalyzedEntry>,
}

/// A part no pipeline analyzed, on the wire: its path and its modality.
#[derive(serde::Serialize, serde::Deserialize)]
struct UnanalyzedEntry {
    id: PartId,
    modality: String,
}

/// The whole artifact set on the wire.
#[derive(serde::Serialize)]
#[serde(rename = "Artifacts")]
struct ArtifactSetWire<'a> {
    source: AuditDigest,
    parts: Vec<ArtifactEntry<'a>>,
}

impl Serialize for AppliedReport {
    /// Serialize as the [`Report`] it was applied from.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl Serialize for Report {
    /// Serialize to
    /// `{ id, source, policy, format, engine, in_scope, analyzed, parts: [ { id: [seg..], modality, class, entities } ], stripped, charsets, unanalyzed }`,
    /// a part's `class` left out when it holds the document's body, and
    /// `charsets` when every text part was read in UTF-8. Every part,
    /// the document's own content (an empty path) and every nested container
    /// part, is one entry, keyed by its full path so no two collide, and in
    /// path order so identical reports serialize identically.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let parts: Vec<PartEntry<'_>> = self
            .parts
            .iter()
            .map(|(id, part)| PartEntry {
                id,
                modality: part.entities.modality_name(),
                class: (part.class != ContentClass::Body).then_some(part.class),
                entities: Erased(part.entities.as_ref()),
            })
            .collect();
        let stripped = self.parts().stripped().collect();
        let unanalyzed = self
            .parts()
            .unanalyzed()
            .map(|(id, modality)| UnanalyzedEntry {
                id: id.clone(),
                modality: modality.to_owned(),
            })
            .collect();
        ReportWire {
            id: self.id,
            source: self.source,
            policy: &self.walk.policy,
            format: &self.walk.format,
            engine: &self.walk.engine,
            in_scope: &self.coverage.in_scope,
            analyzed: &self.coverage.analyzed,
            parts,
            stripped,
            charsets: self.parts().charsets().collect(),
            unanalyzed,
        }
        .serialize(serializer)
    }
}

/// One part of a review on the wire. `modality` tags which `Vec<Edit<M>>` the
/// edits parse back as.
#[derive(serde::Serialize)]
struct EditEntry<'a> {
    id: &'a PartId,
    modality: &'static str,
    edits: Erased<'a, dyn EditGroup>,
}

/// The whole review on the wire.
#[derive(serde::Serialize)]
#[serde(rename = "Review")]
struct ReviewWire<'a> {
    against: AuditDigest,
    parts: Vec<EditEntry<'a>>,
}

impl Serialize for Review {
    /// Serialize to `{ against, parts: [ { id: [seg..], modality, edits } ] }`,
    /// the parts in the order the review first edited them.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let parts = self
            .parts
            .iter()
            .map(|(id, edits)| EditEntry {
                id,
                modality: edits.modality_name(),
                edits: Erased(edits.as_ref()),
            })
            .collect();
        ReviewWire {
            against: self.against,
            parts,
        }
        .serialize(serializer)
    }
}

impl Serialize for Artifacts {
    /// Serialize to `{ parts: [ { id: [seg..], modality, artifact } ] }`,
    /// mirroring the [`Report`]'s shape and order. The set holds only enriched
    /// parts, so even an empty artifact (an image OCR'd to no text) is
    /// persisted, and a restored re-run reuses it rather than re-enriching.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let parts: Vec<ArtifactEntry<'_>> = self
            .parts
            .iter()
            .map(|(id, entry)| ArtifactEntry {
                id,
                modality: entry.modality.name,
                artifact: Erased(entry.artifact.as_ref()),
            })
            .collect();
        ArtifactSetWire {
            source: self.source,
            parts,
        }
        .serialize(serializer)
    }
}

// ---- The generic deserialization core -------------------------------------
//
// A `Report` (entities), an `Artifacts` (artifacts), and a `Review` (edits)
// read their parts from the same `{ parts: [..] }` wire shape of `{ id,
// modality, X }` entries. A `Leaf` captures everything that differs between
// them there: the field name, the struct names, which registry parser
// reconstructs a buffered group, and how a parsed group is stored. The parts
// seeds below are generic over it; each set's own seed reads its other fields.

/// What the parts of a [`Report`], an [`Artifacts`], and a [`Review`] differ
/// by. Everything else, the buffered, order-independent `{ id, modality, X }`
/// traversal and the `{ parts: [..] }` assembly, is shared.
pub(super) trait Leaf {
    /// One reconstructed group of this leaf.
    type Parsed;
    /// The parts this leaf reconstructs, which a set is assembled from.
    type Set: Default;

    /// The wire field carrying this leaf's payload inside a part entry:
    /// `"entities"` for a report, `"artifact"` for an artifact set, `"edits"`
    /// for a review.
    const FIELD: &'static str;
    /// The part-entry struct name: `"PartEntry"`, `"ArtifactEntry"`, or
    /// `"EditEntry"`.
    const GROUP_NAME: &'static str;
    /// The whole-set struct name: `"Report"`, `"Artifacts"`, or `"Review"`.
    const SET_NAME: &'static str;
    /// The whole set's fields on the wire, for a format that reads a struct by
    /// its field list.
    const SET_FIELDS: &'static [&'static str];
    /// What `expecting` writes for one part entry.
    const GROUP_EXPECTING: &'static str;
    /// What `expecting` writes for the whole set.
    const SET_EXPECTING: &'static str;

    /// Reconstruct one entry's payload, applying this leaf's
    /// unregistered-modality policy. `entry` is the registered name and entry
    /// for the entry's modality tag `name`, and `value` its buffered payload
    /// (already read from the `FIELD` field). Returns `None` when the entry is
    /// skipped.
    fn parse<E: DeError>(
        entry: Option<(&'static str, ModalityEntry)>,
        name: &str,
        value: Value,
    ) -> Result<Option<Self::Parsed>, E>;

    /// Store a reconstructed part group, keyed by `id`, into the parts, with
    /// the `class` its entry names, if any.
    fn set_part(set: &mut Self::Set, id: PartId, class: Option<ContentClass>, parsed: Self::Parsed);
}

/// The report leaf: a group's `entities` reconstruct as a boxed
/// `Vec<Entity<M>>`. An unregistered modality is skipped only when empty; a
/// non-empty one is a hard error, since its entities may carry reviewer edits.
pub(super) struct EntityLeaf;

/// A report's parts, as the generic seeds assemble them.
#[derive(Default)]
pub(super) struct ReportParts(BTreeMap<PartId, ReportPart>);

impl Leaf for EntityLeaf {
    type Parsed = Box<dyn EntityGroup>;
    type Set = ReportParts;

    const FIELD: &'static str = "entities";
    const GROUP_EXPECTING: &'static str = "a { id, modality, entities } part entry";
    const GROUP_NAME: &'static str = "PartEntry";
    const SET_EXPECTING: &'static str = "a { id, source, parts: [..] } report";
    const SET_FIELDS: &'static [&'static str] = &[
        "id",
        "source",
        "policy",
        "format",
        "engine",
        "in_scope",
        "analyzed",
        "parts",
        "stripped",
        "charsets",
        "unanalyzed",
    ];
    const SET_NAME: &'static str = "Report";

    fn parse<E: DeError>(
        entry: Option<(&'static str, ModalityEntry)>,
        name: &str,
        value: Value,
    ) -> Result<Option<Box<dyn EntityGroup>>, E> {
        let parser = entry.map(|(_, entry)| entry.parse_entities);
        Required::new(Self::FIELD, parser).parse(name, value)
    }

    fn set_part(
        parts: &mut ReportParts,
        id: PartId,
        class: Option<ContentClass>,
        entities: Box<dyn EntityGroup>,
    ) {
        let class = class.unwrap_or(ContentClass::Body);
        parts.0.insert(id, ReportPart { class, entities });
    }
}

/// A required array field of a part entry (`entities` or `edits`), and the
/// parser of the modality the entry names, when one is registered.
struct Required<T> {
    field: &'static str,
    parser: Option<Parser<T>>,
}

impl<T> Required<T> {
    fn new(field: &'static str, parser: Option<Parser<T>>) -> Self {
        Self { field, parser }
    }

    /// Parse the field's buffered `value`, for the entry's modality `name`.
    ///
    /// The field must be an array: an absent or null one is malformed, not
    /// empty, since it could be a reviewer's work silently dropped. An
    /// unregistered modality is skipped only when its array is empty (nothing
    /// to lose, as in `analyze`), and rejected otherwise.
    fn parse<E: DeError>(self, name: &str, value: Value) -> Result<Option<T>, E> {
        let field = self.field;
        let count = match &value {
            Value::Unit => return Err(E::missing_field(field)),
            Value::Seq(items) => items.len(),
            _ => return Err(E::custom(format!("`{field}` must be an array"))),
        };
        let Some(parser) = self.parser else {
            if count == 0 {
                return Ok(None);
            }
            return Err(E::custom(format!(
                "no registered modality for `{name}` (its {count} {field} would be dropped)"
            )));
        };
        let mut erased = <dyn erased_serde::Deserializer<'_>>::erase(value.into_deserializer());
        parser(&mut erased).map(Some).map_err(E::custom)
    }
}

/// The artifact leaf: a group's `artifact` reconstructs as a boxed
/// `M::Artifact`. An unregistered *or* absent modality simply yields nothing,
/// an artifact carries no reviewer-editable state, so dropping it loses no work
/// (a re-run re-enriches).
pub(super) struct ArtifactLeaf;

/// An artifact set's parts, as the generic seeds assemble them.
#[derive(Default)]
pub(super) struct ArtifactParts(Vec<(PartId, ModalityTag, Box<dyn ArtifactGroup>)>);

/// One reconstructed artifact group: the erased artifact plus its modality.
pub(super) struct ParsedArtifact {
    entry: ModalityEntry,
    name: &'static str,
    artifact: Box<dyn ArtifactGroup>,
}

impl Leaf for ArtifactLeaf {
    type Parsed = ParsedArtifact;
    type Set = ArtifactParts;

    const FIELD: &'static str = "artifact";
    const GROUP_EXPECTING: &'static str = "a { id, modality, artifact } part entry";
    const GROUP_NAME: &'static str = "ArtifactEntry";
    const SET_EXPECTING: &'static str = "a { source, parts: [..] } artifact set";
    const SET_FIELDS: &'static [&'static str] = &["source", "parts"];
    const SET_NAME: &'static str = "Artifacts";

    fn parse<E: DeError>(
        entry: Option<(&'static str, ModalityEntry)>,
        _name: &str,
        value: Value,
    ) -> Result<Option<ParsedArtifact>, E> {
        // A dropped artifact loses no work (a re-run re-enriches), so anything
        // that leaves nothing to reconstruct is skipped rather than rejected:
        // an unregistered modality (no parser), or an absent/null `artifact`
        // field (`Value::Unit`, a payload that was never enriched) that the
        // modality's artifact does not itself read from.
        let Some((name, entry)) = entry else {
            return Ok(None);
        };
        let null = matches!(value, Value::Unit);
        let mut erased = <dyn erased_serde::Deserializer<'_>>::erase(value.into_deserializer());
        let artifact = match (entry.parse_artifact)(&mut erased) {
            Ok(artifact) => artifact,
            Err(_) if null => return Ok(None),
            Err(error) => return Err(E::custom(error)),
        };
        Ok(Some(ParsedArtifact {
            entry,
            name,
            artifact,
        }))
    }

    fn set_part(
        parts: &mut ArtifactParts,
        id: PartId,
        _class: Option<ContentClass>,
        parsed: ParsedArtifact,
    ) {
        let modality = ModalityTag {
            id: parsed.entry.type_id,
            name: parsed.name,
        };
        parts.0.push((id, modality, parsed.artifact));
    }
}

/// The review leaf: a part's `edits` reconstruct as a boxed `Vec<Edit<M>>`. An
/// unregistered modality is skipped only when empty; a non-empty one is a hard
/// error, since dropping its edits could leave an include unapplied.
pub(super) struct EditLeaf;

/// A review's parts, as the generic seeds assemble them.
#[derive(Default)]
pub(super) struct ReviewParts(Vec<(PartId, Box<dyn EditGroup>)>);

impl Leaf for EditLeaf {
    type Parsed = Box<dyn EditGroup>;
    type Set = ReviewParts;

    const FIELD: &'static str = "edits";
    const GROUP_EXPECTING: &'static str = "a { id, modality, edits } part entry";
    const GROUP_NAME: &'static str = "EditEntry";
    const SET_EXPECTING: &'static str = "a { against, parts: [..] } review";
    const SET_FIELDS: &'static [&'static str] = &["against", "parts"];
    const SET_NAME: &'static str = "Review";

    fn parse<E: DeError>(
        entry: Option<(&'static str, ModalityEntry)>,
        name: &str,
        value: Value,
    ) -> Result<Option<Box<dyn EditGroup>>, E> {
        let parser = entry.map(|(_, entry)| entry.parse_edits);
        Required::new(Self::FIELD, parser).parse(name, value)
    }

    fn set_part(
        parts: &mut ReviewParts,
        id: PartId,
        _class: Option<ContentClass>,
        edits: Box<dyn EditGroup>,
    ) {
        parts.0.push((id, edits));
    }
}

/// A serialized part entry: `{ id: [seg..], modality, X }` (`X` is `entities`
/// or `artifact`). Deserializes by buffering all three fields (in any order, a
/// review layer may reorder keys), resolving the `modality`'s registered entry,
/// then running that entry's parser over the buffered payload. Yields the
/// entry's full [`PartId`] and its parsed group (`None` when the leaf's
/// unregistered-modality policy skips the group, the id is still returned so a
/// later duplicate is caught).
struct PartEntrySeed<'a, L> {
    registry: &'a Schema,
    _leaf: PhantomData<L>,
}

impl<'a, L> PartEntrySeed<'a, L> {
    fn new(registry: &'a Schema) -> Self {
        Self {
            registry,
            _leaf: PhantomData,
        }
    }
}

/// A part entry as read: its path, the class it names, and its parsed group.
type ReadEntry<P> = (PartId, Option<ContentClass>, Option<P>);

impl<'de, L: Leaf> DeserializeSeed<'de> for PartEntrySeed<'_, L> {
    type Value = ReadEntry<L::Parsed>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_struct(L::GROUP_NAME, &["id", "modality", "class", L::FIELD], self)
    }
}

impl<'de, L: Leaf> Visitor<'de> for PartEntrySeed<'_, L> {
    type Value = ReadEntry<L::Parsed>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(L::GROUP_EXPECTING)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        // Order-independent: a review layer's JSON tooling may reorder keys, so
        // the payload can arrive before `modality`. Buffer all three, then resolve
        // the parser and parse the payload after the map is fully read. Unknown
        // fields are ignored (as at the set level) so the format can grow.
        let mut id: Option<PartId> = None;
        let mut modality: Option<String> = None;
        let mut class: Option<ContentClass> = None;
        let mut payload: Option<Value> = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == "id" {
                once(&mut map, &mut id, "id", PhantomData)?;
            } else if key == "modality" {
                once(&mut map, &mut modality, "modality", PhantomData)?;
            } else if key == "class" {
                once(&mut map, &mut class, "class", PhantomData)?;
            } else if key == L::FIELD {
                // Buffered, not parsed yet: the modality (hence the parser) may
                // not have been seen. A `Value` round-trips into a deserializer
                // in `Leaf::parse`.
                once(&mut map, &mut payload, L::FIELD, PhantomData)?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        let part_id = id.ok_or_else(|| DeError::missing_field("id"))?;
        let name = modality.ok_or_else(|| DeError::missing_field("modality"))?;
        // An absent payload field is `Value::Unit` (the same value a JSON `null`
        // yields), so `Leaf::parse` decides what a missing payload means for its
        // side, entities require one, an artifact treats it as "not enriched".
        let payload = payload.unwrap_or(Value::Unit);
        let parsed = L::parse(self.registry.entry(&name), &name, payload)?;
        Ok((part_id, class, parsed))
    }
}

/// `parts` is an array of `{ id, modality, X }` entries, each keyed by its full
/// [`PartId`] path.
struct PartsSeed<'a, L> {
    registry: &'a Schema,
    _leaf: PhantomData<L>,
}

impl<'a, L> PartsSeed<'a, L> {
    fn new(registry: &'a Schema) -> Self {
        Self {
            registry,
            _leaf: PhantomData,
        }
    }
}

impl<'de, L: Leaf> DeserializeSeed<'de> for PartsSeed<'_, L> {
    type Value = L::Set;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de, L: Leaf> Visitor<'de> for PartsSeed<'_, L> {
    type Value = L::Set;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of part entries")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut set = L::Set::default();
        // Full paths already seen, a repeated path would silently overwrite the
        // earlier group (and its entity edits), so reject it. A skipped
        // (unregistered-and-empty) entry still records its path so a later
        // duplicate is caught.
        let mut seen = HashSet::new();
        while let Some((id, class, parsed)) =
            seq.next_element_seed(PartEntrySeed::<L>::new(self.registry))?
        {
            if !seen.insert(id.clone()) {
                return Err(DeError::custom(format!("duplicate part id `{id}`")));
            }
            if let Some(parsed) = parsed {
                L::set_part(&mut set, id, class, parsed);
            }
        }
        Ok(set)
    }
}

/// Read the value of `field` into `slot` through `seed`, refusing a second one.
/// A plain value's seed is `PhantomData`.
fn once<'de, A, S>(
    map: &mut A,
    slot: &mut Option<S::Value>,
    field: &'static str,
    seed: S,
) -> Result<(), A::Error>
where
    A: MapAccess<'de>,
    S: DeserializeSeed<'de>,
{
    if slot.is_some() {
        return Err(DeError::duplicate_field(field));
    }
    *slot = Some(map.next_value_seed(seed)?);
    Ok(())
}

/// Reconstructs an [`Artifacts`] from its `{ source, parts: [..] }` wire form,
/// each entry parsed through the registry. Drives [`Schema::read`] for an
/// artifact set.
pub(super) struct ArtifactSetSeed<'a> {
    registry: &'a Schema,
}

impl<'a> ArtifactSetSeed<'a> {
    pub(super) fn new(registry: &'a Schema) -> Self {
        Self { registry }
    }
}

impl<'de> DeserializeSeed<'de> for ArtifactSetSeed<'_> {
    type Value = Artifacts;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Artifacts, D::Error> {
        deserializer.deserialize_struct(ArtifactLeaf::SET_NAME, ArtifactLeaf::SET_FIELDS, self)
    }
}

impl<'de> Visitor<'de> for ArtifactSetSeed<'_> {
    type Value = Artifacts;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(ArtifactLeaf::SET_EXPECTING)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Artifacts, A::Error> {
        let mut source: Option<AuditDigest> = None;
        let mut parts: Option<ArtifactParts> = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "source" => {
                    once(&mut map, &mut source, "source", PhantomData)?;
                }
                "parts" => {
                    let seed = PartsSeed::<ArtifactLeaf>::new(self.registry);
                    once(&mut map, &mut parts, "parts", seed)?;
                }
                // Any other field is ignored. `parts` is optional: a set with
                // no parts is valid.
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let source = source.ok_or_else(|| DeError::missing_field("source"))?;
        let mut set = Artifacts::new(source);
        for (id, modality, artifact) in parts.unwrap_or_default().0 {
            set.set_part(id, modality, artifact);
        }
        Ok(set)
    }
}

/// Reconstructs a [`Report`] from its `{ id, source, parts: [..], stripped }`
/// wire form: its identity, the digest of its document's bytes, its parts
/// through the [`EntityLeaf`], and the hidden content stripped. Drives
/// [`Schema::read`] for a report.
pub(super) struct ReportSeed<'a> {
    registry: &'a Schema,
}

impl<'a> ReportSeed<'a> {
    pub(super) fn new(registry: &'a Schema) -> Self {
        Self { registry }
    }
}

impl<'de> DeserializeSeed<'de> for ReportSeed<'_> {
    type Value = Report;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Report, D::Error> {
        deserializer.deserialize_struct(EntityLeaf::SET_NAME, EntityLeaf::SET_FIELDS, self)
    }
}

impl<'de> Visitor<'de> for ReportSeed<'_> {
    type Value = Report;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(EntityLeaf::SET_EXPECTING)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Report, A::Error> {
        let mut id: Option<Uuid> = None;
        let mut source: Option<AuditDigest> = None;
        let mut policy: Option<HiddenContentPolicy> = None;
        let mut format: Option<String> = None;
        let mut engine: Option<String> = None;
        let mut in_scope: Option<Vec<LabelRef>> = None;
        let mut analyzed: Option<Vec<Analyzed>> = None;
        let mut parts: Option<ReportParts> = None;
        let mut stripped: Option<Vec<StrippedItem>> = None;
        let mut charsets: Option<Vec<CharsetItem>> = None;
        let mut unanalyzed: Option<Vec<UnanalyzedEntry>> = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "id" => {
                    once(&mut map, &mut id, "id", PhantomData)?;
                }
                "source" => {
                    once(&mut map, &mut source, "source", PhantomData)?;
                }
                "parts" => {
                    let seed = PartsSeed::<EntityLeaf>::new(self.registry);
                    once(&mut map, &mut parts, "parts", seed)?;
                }
                "policy" => {
                    once(&mut map, &mut policy, "policy", PhantomData)?;
                }
                "format" => {
                    once(&mut map, &mut format, "format", PhantomData)?;
                }
                "engine" => {
                    once(&mut map, &mut engine, "engine", PhantomData)?;
                }
                "in_scope" => {
                    once(&mut map, &mut in_scope, "in_scope", PhantomData)?;
                }
                "analyzed" => {
                    once(&mut map, &mut analyzed, "analyzed", PhantomData)?;
                }
                "stripped" => {
                    once(&mut map, &mut stripped, "stripped", PhantomData)?;
                }
                "charsets" => {
                    once(&mut map, &mut charsets, "charsets", PhantomData)?;
                }
                "unanalyzed" => {
                    once(&mut map, &mut unanalyzed, "unanalyzed", PhantomData)?;
                }
                // Any other field is ignored. Only `id` and `source` are
                // required: a report built by hand has nothing else to say.
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let stripped =
            StrippedRecord::from_items(stripped.unwrap_or_default()).map_err(DeError::custom)?;
        let charsets =
            CharsetRecord::from_items(charsets.unwrap_or_default()).map_err(DeError::custom)?;
        let walk = WalkRecord {
            stripped,
            charsets,
            policy: policy.unwrap_or_default(),
            format: format.unwrap_or_default(),
            engine: engine.unwrap_or_default(),
        };
        let mut coverage = Coverage {
            unanalyzed: unanalyzed
                .unwrap_or_default()
                .into_iter()
                .map(|entry| (entry.id, entry.modality))
                .collect(),
            ..Coverage::default()
        };
        coverage.set_in_scope(in_scope.unwrap_or_default());
        for analyzed in analyzed.unwrap_or_default() {
            coverage.record(analyzed);
        }
        Ok(Report {
            id: id.ok_or_else(|| DeError::missing_field("id"))?,
            source: source.ok_or_else(|| DeError::missing_field("source"))?,
            parts: parts.unwrap_or_default().0,
            walk,
            coverage,
        })
    }
}

/// Reconstructs a [`Review`] from its `{ against, parts: [..] }` wire form: the
/// digest it was made against, and its parts through the [`EditLeaf`].
pub(super) struct ReviewSeed<'a> {
    registry: &'a Schema,
}

impl<'a> ReviewSeed<'a> {
    pub(super) fn new(registry: &'a Schema) -> Self {
        Self { registry }
    }
}

impl<'de> DeserializeSeed<'de> for ReviewSeed<'_> {
    type Value = Review;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Review, D::Error> {
        deserializer.deserialize_struct(EditLeaf::SET_NAME, EditLeaf::SET_FIELDS, self)
    }
}

impl<'de> Visitor<'de> for ReviewSeed<'_> {
    type Value = Review;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(EditLeaf::SET_EXPECTING)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Review, A::Error> {
        let mut against: Option<AuditDigest> = None;
        let mut parts: Option<ReviewParts> = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "against" => {
                    once(&mut map, &mut against, "against", PhantomData)?;
                }
                "parts" => {
                    let seed = PartsSeed::<EditLeaf>::new(self.registry);
                    once(&mut map, &mut parts, "parts", seed)?;
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(Review {
            against: against.ok_or_else(|| DeError::missing_field("against"))?,
            parts: parts.unwrap_or_default().0,
        })
    }
}

#[cfg(test)]
mod tests {
    use elide_codec::content::CharsetSource;
    use elide_core::ErrorKind;
    #[cfg(feature = "schema")]
    use elide_core::audit::AuditEvent;
    use elide_core::audit::AuditHash;
    #[cfg(feature = "schema")]
    use elide_core::audit::detection::Dropped;
    use elide_core::audit::review::{Manual, ManualIntent};
    use elide_core::content::{
        ContentCategory, ContentClass, ContentDisposition, HiddenContentPolicy, StrippedBy,
    };
    use elide_core::entity::{Entity, LabelRef};
    use elide_core::modality::text::{Text, TextLocation};
    use elide_core::modality::{Modality, ModalityArtifact};
    use elide_core::primitive::ComponentId;
    #[cfg(feature = "schema")]
    use elide_core::primitive::Confidence;
    #[cfg(feature = "schema")]
    use elide_core::redaction::Attribution;
    #[cfg(feature = "image")]
    use elide_image::modality::{Image, ImageLocation, Layout, LayoutRegion};
    #[cfg(feature = "image")]
    use elide_image::primitive::{BoundingBox, Dimensions, Point};

    use super::*;
    use crate::PartId;
    #[cfg(feature = "schema")]
    use crate::report::test_support::source_only_entity;
    use crate::report::test_support::{Keyed, SOURCE, doc};
    use crate::report::{
        Analyzed, CharsetItem, CharsetRecord, Coverage, StrippedRecord, WalkRecord,
    };

    /// A registry with `Text` registered, the unit under test needs only the
    /// group parsers, not a full orchestrator.
    fn text_registry() -> Schema {
        Schema::new().with_modality::<Text>()
    }

    fn round_trip(report: &Report, registry: &Schema) -> Report {
        let json = serde_json::to_string(report).expect("serialize");
        let mut de = serde_json::Deserializer::from_str(&json);
        match ReportSeed::new(registry).deserialize(&mut de) {
            Ok(report) => report,
            Err(e) => panic!("deserialize: {e}"),
        }
    }

    /// A report reads back with the digest it was written with, and one whose
    /// trail was altered in transit does not read back at all.
    #[test]
    fn a_report_reads_back_only_with_intact_trails() {
        let report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]);
        assert_eq!(
            round_trip(&report, &text_registry()).digest(),
            report.digest()
        );

        let mut value = serde_json::to_value(&report).unwrap();
        value["parts"][0]["entities"][0]["audit"][0]["confidence"] = serde_json::json!(0.01);
        let json = value.to_string();
        let mut de = serde_json::Deserializer::from_str(&json);
        assert!(
            ReportSeed::new(&text_registry())
                .deserialize(&mut de)
                .is_err()
        );
    }

    #[test]
    fn checked_restore_rejects_a_valid_but_shortened_entity_trail() {
        let original = Entity::fixture("EMAIL_ADDRESS", 0..4);
        let mut reviewed = original.clone();
        reviewed.record_manual(Manual::new(
            "reviewer-7",
            ManualIntent::Suppress,
            original.location().clone(),
        ));
        let report = Report::new(SOURCE).insert_part::<Text>(doc(), vec![reviewed]);
        let registry = text_registry();
        let expected = report.digest();
        let mut wire = serde_json::to_value(&report).unwrap();

        let intact: Report = registry.read(&expected, wire.clone()).unwrap();
        assert!(intact.parts().get::<Text>(&doc()).unwrap().entities()[0].is_suppressed());

        // Replace the reviewed entity with its intact pre-review version,
        // retaining both the report ID and entity ID.
        wire["parts"][0]["entities"][0] = serde_json::to_value(&original).unwrap();
        let unchecked: Report = registry.read_unchecked(wire.clone()).unwrap();
        let part = unchecked.parts().get::<Text>(&doc()).unwrap();
        assert!(!part.entities()[0].is_suppressed());
        assert!(part.entities()[0].audit().verify().is_ok());

        let Err(err) = registry.read::<Report, _>(&expected, wire) else {
            panic!("a valid but shortened trail must not match the stored digest");
        };
        assert_eq!(err.kind(), ErrorKind::Integrity);
    }

    #[test]
    fn a_review_requires_a_registered_modality_only_for_nonempty_edits() {
        let report = Report::new(SOURCE);
        let mut review = Review::new(&report);
        let registry = Schema::new();
        let mut empty = serde_json::json!({
            "against": review.against(),
            "parts": [{ "id": ["document"], "modality": "text", "edits": [] }],
        });
        let restored: Review = registry.read(&review.digest(), empty.clone()).unwrap();
        assert!(restored.is_empty());

        // A missing or null edits field is not an empty, skippable group.
        for edits in [None, Some(serde_json::Value::Null)] {
            let entry = empty["parts"][0].as_object_mut().unwrap();
            entry.remove("edits");
            if let Some(edits) = edits {
                entry.insert("edits".into(), edits);
            }
            let err = registry
                .read::<Review, _>(&review.digest(), empty.clone())
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::MalformedInput);
        }

        let mut part = review.part::<Text>(&doc()).unwrap();
        part.include("EMAIL_ADDRESS", TextLocation::inline(0..5));
        let wire = serde_json::to_value(&review).unwrap();
        let err = registry
            .read::<Review, _>(&review.digest(), wire.clone())
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MalformedInput);
        let restored: Review = text_registry().read(&review.digest(), wire).unwrap();
        assert_eq!(restored.edits::<Text>(&doc()).unwrap().len(), 1);
    }

    #[test]
    fn serializes_to_part_list_view() {
        // The `{ parts: [..] }` shape is exercised end to end (with a real
        // container) in the docx integration test; here we check the entry shape
        // and the empty-parts case directly.
        let report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]);

        let value = serde_json::to_value(&report).unwrap();
        // parts is an array of `{ id, modality, entities }` entries.
        let parts = value["parts"].as_array().expect("parts is an array");
        assert_eq!(parts.len(), 1);
        assert_eq!(value["source"], SOURCE.to_string());
        assert_eq!(parts[0]["id"], serde_json::json!([]));
        assert_eq!(parts[0]["modality"], "text");
        assert_eq!(parts[0]["entities"][0]["label"], "EMAIL_ADDRESS");

        // No parts → an empty array.
        let empty = serde_json::to_value(Report::new(SOURCE)).unwrap();
        assert!(empty["parts"].as_array().unwrap().is_empty());
    }

    #[test]
    fn the_stripped_section_is_written_by_category_and_class_and_read_back() {
        let mut record = StrippedRecord::default();
        record.record(
            PartId::leaf("report.docx").child("word/comments.xml"),
            ContentClass::Comment,
            3,
            StrippedBy::Policy,
        );
        let mut report = Report::new(SOURCE);
        report.walk = WalkRecord {
            stripped: record,
            ..WalkRecord::default()
        };

        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(
            value["stripped"],
            serde_json::json!([{
                "id": ["report.docx", "word/comments.xml"],
                "category": "collaboration",
                "class": "comment",
                "count": 3,
                "stripped_by": "policy",
            }])
        );
        assert_eq!(
            round_trip(&report, &text_registry())
                .parts()
                .stripped()
                .collect::<Vec<_>>(),
            report.parts().stripped().collect::<Vec<_>>()
        );
    }

    /// What the walk saw beside the stripped section (the policy, the format,
    /// the engine) and how far the analysis reached (the labels in scope, what
    /// analyzed each modality, the parts nothing analyzed) are written, covered
    /// by the digest, and read back as they were.
    #[test]
    fn the_walk_and_coverage_read_back_under_the_digest() {
        let mut report = Report::new(SOURCE);
        report.walk = WalkRecord {
            policy: HiddenContentPolicy::default()
                .with_category(ContentCategory::Metadata, ContentDisposition::Scan),
            format: "elide.document.docx".to_owned(),
            ..WalkRecord::default()
        };
        let mut coverage = Coverage {
            unanalyzed: [(PartId::leaf("word/media/image1.png"), "image".to_owned())].into(),
            ..Coverage::default()
        };
        coverage.set_in_scope([
            LabelRef::new("phone_number"),
            LabelRef::new("email_address"),
        ]);
        coverage.record(Analyzed {
            modality: "text".to_owned(),
            recognizers: vec![ComponentId::new("phone-pattern", "1")],
            enrichers: Vec::new(),
        });
        report.coverage = coverage;

        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["format"], "elide.document.docx");
        assert_eq!(
            value["in_scope"],
            serde_json::json!(["email_address", "phone_number"])
        );
        assert_eq!(
            value["analyzed"],
            serde_json::json!([{
                "modality": "text",
                "recognizers": [{ "name": "phone-pattern", "version": "1" }],
                "enrichers": [],
            }])
        );
        assert_eq!(
            value["unanalyzed"],
            serde_json::json!([{ "id": ["word/media/image1.png"], "modality": "image" }])
        );
        let back = round_trip(&report, &text_registry());
        assert_eq!(back.digest(), report.digest());
        assert_eq!(back.policy(), report.policy());
        assert_eq!(back.in_scope(), report.in_scope());
        assert_eq!(back.analyzed(), report.analyzed());
        assert_eq!(
            back.parts().unanalyzed().collect::<Vec<_>>(),
            report.parts().unanalyzed().collect::<Vec<_>>()
        );

        let mut other = Report::new(SOURCE);
        other.id = report.id;
        assert_ne!(
            other.digest(),
            report.digest(),
            "the walk and coverage are covered"
        );
    }

    /// The charsets section is written by part, read back under the digest, and
    /// refused when it lists a part twice, one read in UTF-8, or a charset no
    /// text is read in.
    #[test]
    fn the_charsets_section_is_read_back_under_its_digest() {
        let item = CharsetItem {
            part: PartId::leaf("notes.txt"),
            charset: "windows-1252".to_owned(),
            source: CharsetSource::Guessed,
        };
        let mut report = Report::new(SOURCE);
        report.walk = WalkRecord {
            charsets: CharsetRecord::from_items(vec![item.clone()]).unwrap(),
            ..WalkRecord::default()
        };
        let registry = text_registry();
        let json = serde_json::to_string(&report).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            value["charsets"],
            serde_json::json!([{
                "id": ["notes.txt"],
                "charset": "windows-1252",
                "source": "guessed",
            }])
        );

        let back: Report = registry
            .read(
                &report.digest(),
                &mut serde_json::Deserializer::from_str(&json),
            )
            .unwrap();
        assert_eq!(back.parts().charsets().collect::<Vec<_>>(), [item]);

        let tampered = json.replace("\"guessed\"", "\"content_type\"");
        let refused = registry.read::<Report, _>(
            &report.digest(),
            &mut serde_json::Deserializer::from_str(&tampered),
        );
        assert!(refused.is_err(), "a changed charsets section is refused");

        let with = |charsets: serde_json::Value| {
            let mut value = value.clone();
            value["charsets"] = charsets;
            registry
                .read_unchecked::<Report, _>(value)
                .err()
                .map(|error| error.to_string())
        };
        let item = &value["charsets"][0];
        let refused = with(serde_json::json!([item, item])).expect("a part listed twice");
        assert!(refused.contains("listed twice"), "{refused}");
        let mut utf8 = item.clone();
        utf8["charset"] = "utf-8".into();
        let refused = with(serde_json::json!([utf8])).expect("a part read in UTF-8");
        assert!(refused.contains("UTF-8"), "{refused}");
        let mut unread = item.clone();
        unread["charset"] = "no-such-charset".into();
        let refused = with(serde_json::json!([unread])).expect("a charset no text is read in");
        assert!(refused.contains("no-such-charset"), "{refused}");
    }

    /// A part's class is written on its entry, left out for the body, and read
    /// back under the digest, which it counts toward.
    #[test]
    fn a_part_class_is_read_back_under_its_digest() {
        let part = PartId::root().child("docProps/core.xml");
        let mut report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..4)])
            .insert_part::<Text>(part.clone(), vec![Entity::fixture("PERSON", 0..4)]);
        report.parts.get_mut(&part).unwrap().class = ContentClass::Properties;
        let registry = text_registry();
        let json = serde_json::to_string(&report).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(value["parts"][0].get("class").is_none());
        assert_eq!(value["parts"][1]["class"], "properties");
        let back: Report = registry
            .read(
                &report.digest(),
                &mut serde_json::Deserializer::from_str(&json),
            )
            .unwrap();
        assert_eq!(back.parts().class(&part), Some(ContentClass::Properties));
        assert_eq!(back.parts().class(&doc()), Some(ContentClass::Body));
        assert_eq!(
            back.parts().get::<Text>(&part).unwrap().class(),
            ContentClass::Properties
        );

        let mut edited = value;
        edited["parts"][1]["class"] = "comment".into();
        let refused = registry.read::<Report, _>(&report.digest(), edited);
        assert!(refused.is_err(), "a class edited after the digest");
    }

    /// A report whose text was all read in UTF-8 has no charsets section, and
    /// digests as one without it.
    #[test]
    fn a_report_read_all_in_utf8_has_no_charsets_section() {
        let report = Report::new(SOURCE);
        let value = serde_json::to_value(&report).unwrap();
        assert!(value.get("charsets").is_none());
    }

    #[test]
    fn a_report_reads_its_stripped_section_back_under_its_digest() {
        let mut record = StrippedRecord::default();
        record.record(
            PartId::leaf("report.docx").child("word/comments.xml"),
            ContentClass::Comment,
            3,
            StrippedBy::Policy,
        );
        let mut report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]);
        report.walk = WalkRecord {
            stripped: record,
            ..WalkRecord::default()
        };
        let applied = AppliedReport(report);
        let registry = text_registry();
        let json = serde_json::to_string(&applied).unwrap();

        let back: AppliedReport = registry
            .read(
                &applied.digest(),
                &mut serde_json::Deserializer::from_str(&json),
            )
            .unwrap();
        assert_eq!(
            back.parts().stripped().collect::<Vec<_>>(),
            applied.parts().stripped().collect::<Vec<_>>()
        );
        assert_eq!(back.certificate(), applied.certificate());

        let tampered = json.replace("\"count\":3", "\"count\":1");
        assert_ne!(tampered, json);
        let refused = registry.read::<AppliedReport, _>(
            &applied.digest(),
            &mut serde_json::Deserializer::from_str(&tampered),
        );
        assert!(refused.is_err(), "a changed stripped section is refused");

        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let stripped = value["stripped"].as_array_mut().unwrap();
        stripped.push(stripped[0].clone());
        let Err(repeated) = registry.read_unchecked::<Report, _>(value) else {
            panic!("an item listed twice is refused");
        };
        assert!(repeated.to_string().contains("listed twice"), "{repeated}");

        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let stripped = value["stripped"].as_array_mut().unwrap();
        let mut empty = stripped[0].clone();
        empty["count"] = serde_json::json!(0);
        stripped.insert(0, empty);
        let Err(uncounted) = registry.read_unchecked::<Report, _>(value) else {
            panic!("an item with no count is refused");
        };
        assert!(uncounted.to_string().contains("no count"), "{uncounted}");
    }

    /// A nested part serializes its full path as a segment array, so a part
    /// nested inside one document never collides with a same-named part in
    /// another, the collision the old `last_segment` wire form could hit.
    #[test]
    fn serializes_a_nested_path_as_a_segment_array() {
        let nested = PartId::leaf("scan-A.docx").child("word/media/image1.png");
        let report = Report::new(SOURCE)
            .insert_part::<Text>(nested, vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]);

        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(
            value["parts"][0]["id"],
            serde_json::json!(["scan-A.docx", "word/media/image1.png"]),
        );
    }

    /// The hand-written [`JsonSchema`] must accept what [`Serialize`] produces,
    /// the drift guard. A populated report (a document plus a nested container
    /// part), a single empty document, and an empty report all validate against
    /// `schema_for!(Report)`; any divergence between the two hand-written impls
    /// fails here rather than silently shipping a schema that lies.
    ///
    /// [`JsonSchema`]: super::json
    #[cfg(feature = "schema")]
    #[test]
    fn serialized_reports_validate_against_the_schema() {
        let schema = serde_json::to_value(schemars::schema_for!(Report)).unwrap();

        let with_part = Report::new(SOURCE)
            .insert_part::<Text>(
                doc(),
                // A decoded finding and a source-only reviewer add: both coordinate
                // arms must validate against the schema on the wire.
                vec![
                    Entity::fixture("EMAIL_ADDRESS", 0..4),
                    source_only_entity("US_SSN"),
                ],
            )
            .insert_part::<Text>(
                doc().child("word/media/image1.png"),
                vec![Entity::fixture("PHONE_NUMBER", 0..4)],
            );

        for report in [
            with_part,
            Report::new(SOURCE).insert_part::<Text>(doc(), Vec::new()),
            Report::new(SOURCE),
        ] {
            let json = serde_json::to_value(&report).unwrap();
            if let Err(e) = jsonschema::validate(&schema, &json) {
                panic!("serialized report does not match its schema: {e}\n{json:#}");
            }
        }
    }

    /// The part-entity drift guard, mirroring the report's: an entity found by
    /// its id serializes as one part entry holding the entity exactly as the
    /// report writes it, and validates against `schema_for!(PartEntity)`,
    /// whether a recognizer found it, a reviewer included it, or detection
    /// dropped it.
    #[cfg(feature = "schema")]
    #[test]
    fn part_entities_serialize_as_the_report_writes_them() {
        let schema = serde_json::to_value(schemars::schema_for!(PartEntity)).unwrap();
        // A detection dropped is still found: its trail says why.
        let mut dropped = Entity::fixture("PERSON_NAME", 5..9);
        dropped.record(AuditEvent::new(
            Confidence::MAX,
            Dropped::rejected(ComponentId::new("threshold", "1")),
        ));
        let entities = vec![
            Entity::fixture("EMAIL_ADDRESS", 0..4),
            source_only_entity("US_SSN"),
            dropped,
        ];
        let nested = doc().child("word/media/image1.png");
        let report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), entities.clone())
            .insert_part::<Text>(nested.clone(), vec![Entity::fixture("PHONE_NUMBER", 0..4)]);

        for entity in &entities {
            let found = report.parts().find(entity.id()).unwrap();
            assert_eq!(found.part(), &doc());
            assert_eq!(found.modality(), "text");
            assert_eq!(found.entity().id(), entity.id());
            assert_eq!(found.entity().is_dropped(), entity.is_dropped());

            let json = serde_json::to_value(found).unwrap();
            if let Err(e) = jsonschema::validate(&schema, &json) {
                panic!("serialized part entity does not match its schema: {e}\n{json:#}");
            }
            assert_eq!(json["id"], serde_json::json!([]));
            assert_eq!(json["entity"], serde_json::to_value(entity).unwrap());
        }
        let nested_id = report.parts().get::<Text>(&nested).unwrap().entities()[0].id();
        assert_eq!(report.parts().find(nested_id).unwrap().part(), &nested);
        assert!(report.parts().find(Uuid::now_v7()).is_none());
    }

    /// The review-side drift guard, mirroring the report's: a serialized
    /// [`Review`] with every kind of edit validates against its hand-written
    /// schema.
    #[cfg(feature = "schema")]
    #[test]
    fn serialized_reviews_validate_against_the_schema() {
        let schema = serde_json::to_value(schemars::schema_for!(Review)).unwrap();
        let entity = Entity::fixture("EMAIL_ADDRESS", 0..4);
        let id = entity.id();
        let report = Report::new(SOURCE).insert_part::<Text>(doc(), vec![entity]);

        let mut review = Review::new(&report);
        let mut part = review
            .part::<Text>(&doc())
            .unwrap()
            .because(Attribution::freeform("why"));
        let included = part.include("PERSON_NAME", TextLocation::inline(8..12));
        part.relabel(included, "ORGANIZATION")
            .relocate(id, TextLocation::inline(0..6))
            .suppress(id)
            .suppress_within(TextLocation::inline(0..20));

        for review in [review, Review::new(&report)] {
            let json = serde_json::to_value(&review).unwrap();
            if let Err(e) = jsonschema::validate(&schema, &json) {
                panic!("serialized review does not match its schema: {e}\n{json:#}");
            }
        }
    }

    /// The artifact-side drift guard, mirroring the report's: a serialized
    /// [`Artifacts`] validates against its hand-written schema, so a change to
    /// one that is not made to the other fails here rather than handing a
    /// generated client a schema that lies about the wire.
    ///
    /// Uses an `Image` artifact for a payload with regions, so it needs `image`
    /// as well as `schema`.
    #[cfg(all(feature = "schema", feature = "image"))]
    #[test]
    fn serialized_artifact_sets_validate_against_the_schema() {
        let schema = serde_json::to_value(schemars::schema_for!(Artifacts)).unwrap();

        let bbox = BoundingBox::from_origin(Point::new(0.0, 0.0), Dimensions::new(100.0, 20.0));
        let layout = Layout::new(vec![LayoutRegion::new(
            ImageLocation::new(bbox),
            "hi Alice",
        )]);
        let with_part = Artifacts::new(SOURCE)
            .insert_part::<Image>(doc(), layout)
            .insert_part::<Image>(doc().child("blank"), Layout::default());

        for set in [
            with_part,
            Artifacts::new(SOURCE).insert_part::<Image>(doc(), Layout::default()),
            Artifacts::new(SOURCE),
        ] {
            let json = serde_json::to_value(&set).unwrap();
            if let Err(e) = jsonschema::validate(&schema, &json) {
                panic!("serialized artifact set does not match its schema: {e}\n{json:#}");
            }
        }
    }

    #[test]
    fn round_trips_a_sole_document_report() {
        let report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]);
        let back = round_trip(&report, &text_registry());

        let entities = back
            .parts()
            .get::<Text>(&doc())
            .expect("sole document reconstructed")
            .entities();
        assert_eq!(entities.len(), 1);
        assert_eq!(*entities[0].label(), LabelRef::new("EMAIL_ADDRESS"));
        assert!(
            entities[0].audit().verify().is_ok(),
            "the audit trail survives"
        );
    }

    /// A bare [`Schema`] rebuilds a report with no orchestrator, no analyzers,
    /// anonymizers, or codec registry.
    #[test]
    fn report_deserializer_rebuilds_without_an_orchestrator() {
        let report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]);
        let json = serde_json::to_string(&report).unwrap();

        let mut de = serde_json::Deserializer::from_str(&json);
        let schema = Schema::new().with_modality::<Text>();
        let back: Report = schema.read(&report.digest(), &mut de).expect("rebuilt");
        let entities = back
            .parts()
            .get::<Text>(&doc())
            .expect("sole document reconstructed")
            .entities();
        assert_eq!(*entities[0].label(), LabelRef::new("EMAIL_ADDRESS"));
    }

    #[test]
    fn round_trips_a_nested_part_by_full_path() {
        // A document with a nested container part, its full path must survive.
        let nested = doc().child("word/media/image1.png");
        let report = Report::new(SOURCE)
            .insert_part::<Text>(doc(), vec![Entity::fixture("A", 0..4)])
            .insert_part::<Text>(nested.clone(), vec![Entity::fixture("B", 0..4)]);
        let back = round_trip(&report, &text_registry());

        assert!(
            back.parts().get::<Text>(&doc()).is_ok(),
            "the document present"
        );
        let p = back
            .parts()
            .get::<Text>(&nested)
            .expect("nested part reconstructed by its full path")
            .entities();
        assert_eq!(p.len(), 1);
        assert_eq!(*p[0].label(), LabelRef::new("B"));
    }

    /// Two embedded documents that share a nested part's local id keep distinct
    /// full paths across the round trip, the collision the segment-array wire
    /// form prevents.
    #[test]
    fn round_trips_same_named_nested_parts_in_two_embedded_documents() {
        let a = PartId::leaf("message-1.eml").child("part-2.png");
        let b = PartId::leaf("message-2.eml").child("part-2.png");
        let report = Report::new(SOURCE)
            .insert_part::<Text>(a.clone(), vec![Entity::fixture("A", 0..4)])
            .insert_part::<Text>(b.clone(), vec![Entity::fixture("B", 0..4)]);
        let back = round_trip(&report, &text_registry());

        assert_eq!(
            back.parts()
                .get::<Text>(&a)
                .ok()
                .map(|p| p.entities()[0].label().as_str()),
            Some("A"),
        );
        assert_eq!(
            back.parts()
                .get::<Text>(&b)
                .ok()
                .map(|p| p.entities()[0].label().as_str()),
            Some("B"),
        );
    }

    #[test]
    fn empty_report_round_trips() {
        let back = round_trip(&Report::new(SOURCE), &text_registry());
        assert!(back.parts.is_empty());
    }

    /// A *non-empty* entry naming a modality the registry does not know is
    /// rejected, those entities may carry reviewer edits, and silently dropping
    /// them would lose that work. (The array element need not be a real entity:
    /// the emptiness check fires before any parse.)
    #[test]
    fn unregistered_modality_with_entities_is_rejected() {
        let json = r#"{"parts":[{"id":["a"],"modality":"audio","entities":[{}]}]}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let err = match ReportSeed::new(&text_registry()).deserialize(&mut de) {
            Ok(_) => panic!("a non-empty unregistered entry must be rejected"),
            Err(e) => e,
        };
        assert!(
            err.to_string()
                .contains("no registered modality for `audio`"),
            "got: {err}",
        );
    }

    /// An *empty* entry naming an unregistered modality is skipped, not an
    /// error: an orchestrator without that pipeline could not have redacted the
    /// part anyway, and skipping an empty group loses nothing, matching how
    /// `analyze` ignores a part whose modality has no pipeline. The part is
    /// dropped.
    #[test]
    fn unregistered_empty_group_is_skipped() {
        // Two empty audio parts against a text-only registry: the report
        // reconstructs with no parts.
        let json = r#"{"id":"01960000-0000-7000-8000-000000000000","source":"0000000000000000000000000000000000000000000000000000000000000000","parts":[{"id":[],"modality":"audio","entities":[]},{"id":["b.wav"],"modality":"audio","entities":[]}]}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let back = match ReportSeed::new(&text_registry()).deserialize(&mut de) {
            Ok(report) => report,
            Err(e) => panic!("empty unregistered groups must be skipped: {e}"),
        };
        assert!(back.parts.is_empty(), "empty unregistered parts skipped");
    }

    /// A review layer's JSON tooling may reorder object keys, so an entry with
    /// `entities` before `modality` (and `id` last) must still parse, with
    /// *real* buffered entities, not just an empty array, and the data survive.
    #[test]
    fn entry_fields_may_arrive_in_any_order() {
        // A real entity array, with `entities` before `modality` and `id` last,
        // the reverse of what we emit.
        let entities =
            serde_json::to_string(&vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]).unwrap();
        let json = format!(
            r#"{{"parts":[{{"entities":{entities},"modality":"text","id":[]}}],"source":"0000000000000000000000000000000000000000000000000000000000000000","id":"01960000-0000-7000-8000-000000000000"}}"#
        );
        let mut de = serde_json::Deserializer::from_str(&json);
        let report = match ReportSeed::new(&text_registry()).deserialize(&mut de) {
            Ok(report) => report,
            Err(e) => panic!("key order must not matter: {e}"),
        };
        let entities = report
            .parts()
            .get::<Text>(&doc())
            .expect("entry reconstructed")
            .entities();
        assert_eq!(entities.len(), 1, "the buffered entity survived reordering");
        assert_eq!(*entities[0].label(), LabelRef::new("EMAIL_ADDRESS"));
        assert!(entities[0].audit().verify().is_ok(), "audit data survived");
    }

    /// A report's id is required: without it, nothing ties the report to the
    /// version a review or a digest names.
    #[test]
    fn a_report_without_an_id_is_rejected() {
        let json = r#"{"parts":[]}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        assert!(
            ReportSeed::new(&text_registry())
                .deserialize(&mut de)
                .is_err()
        );
    }

    /// An unknown entry field (a later format version) is ignored, matching the
    /// set-level policy, the wire format can grow additively.
    #[test]
    fn unknown_entry_fields_are_ignored() {
        let json = r#"{"id":"01960000-0000-7000-8000-000000000000","source":"0000000000000000000000000000000000000000000000000000000000000000","parts":[{"id":[],"modality":"text","entities":[],"future":42}]}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        assert!(
            ReportSeed::new(&text_registry())
                .deserialize(&mut de)
                .is_ok(),
            "unknown entry fields must be ignored",
        );
    }

    /// A duplicate top-level field is rejected.
    #[test]
    fn duplicate_report_field_is_rejected() {
        let json = r#"{"parts":[],"parts":[]}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let err = match ReportSeed::new(&text_registry()).deserialize(&mut de) {
            Ok(_) => panic!("duplicate `parts` must be rejected"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("duplicate field"), "got: {err}");
    }

    /// A repeated part path is rejected: silently overwriting the earlier group
    /// would drop its (possibly reviewer-edited) entities, and `anonymize_with`
    /// would apply only the later group. The first entry here is a *skipped*
    /// (unregistered-and-empty `audio`) group, so this also verifies a skipped
    /// entry still reserves its path and cannot be overwritten.
    #[test]
    fn duplicate_part_id_is_rejected() {
        let json = concat!(
            r#"{"parts":["#,
            r#"{"id":["a","b.txt"],"modality":"audio","entities":[]},"#,
            r#"{"id":["a","b.txt"],"modality":"text","entities":[]}]}"#,
        );
        let mut de = serde_json::Deserializer::from_str(json);
        let err = match ReportSeed::new(&text_registry()).deserialize(&mut de) {
            Ok(_) => panic!("a duplicate part id must be rejected"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("duplicate part id `a › b.txt`"),
            "got: {err}",
        );
    }

    /// A report's source is required: without it, nothing says which content
    /// the report may be applied to.
    #[test]
    fn a_report_without_a_source_is_rejected() {
        let json = r#"{"id":"01960000-0000-7000-8000-000000000000","parts":[]}"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let err = match ReportSeed::new(&text_registry()).deserialize(&mut de) {
            Ok(_) => panic!("a report without a source must be rejected"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("missing field `source`"),
            "got: {err}"
        );
    }

    /// An image document's OCR [`Layout`] survives the [`Artifacts`] serialize
    /// round trip, the whole point of persisting it beside the report is that a
    /// re-run reads the same OCR without re-invoking the model. A stored
    /// *empty* artifact (an image OCR'd to no text) survives too, distinct from
    /// an un-enriched payload that was never inserted.
    #[cfg(feature = "image")]
    #[test]
    fn round_trips_an_artifact_set() {
        let bbox = BoundingBox::from_origin(Point::new(0.0, 0.0), Dimensions::new(100.0, 20.0));
        let layout = Layout::new(vec![LayoutRegion::new(
            ImageLocation::new(bbox),
            "hi Alice",
        )]);
        // The sole document carries a real Layout; a nested part was enriched to
        // an *empty* Layout (an image with no text), both stored, both survive.
        let blank = doc().child("blank");
        let set = Artifacts::new(SOURCE)
            .insert_part::<Image>(doc(), layout.clone())
            .insert_part::<Image>(blank.clone(), Layout::default());

        // Both reach the wire: the non-empty document Layout and the
        // enriched-empty nested Layout (omitting the latter forces a needless re-OCR).
        let value = serde_json::to_value(&set).unwrap();
        let parts = value["parts"].as_array().expect("parts is an array");
        assert_eq!(parts.len(), 2);
        assert!(
            parts.iter().all(|p| p["artifact"].is_object()),
            "every artifact reaches the wire, got {value:#}",
        );
        assert!(
            parts.iter().any(|p| p["id"] == serde_json::json!([])),
            "the document's own artifact is keyed by the root",
        );

        // Both reconstruct through the registry: the document as the same Layout,
        // and the nested part as an *empty* Layout that is present (Some), so a
        // re-run seeds it and the enricher skips, rather than re-OCR'ing a blank.
        let registry = Schema::new().with_modality::<Image>();
        let json = serde_json::to_string(&set).unwrap();
        let mut de = serde_json::Deserializer::from_str(&json);
        let back: Artifacts = registry.read(&set.digest(), &mut de).expect("artifacts");
        let restored = back.part::<Image>(&doc()).expect("layout reconstructed");
        assert_eq!(restored, &layout);
        assert_eq!(restored.text(), "hi Alice");
        let part = back
            .part::<Image>(&blank)
            .expect("the enriched-empty part is present, not dropped");
        assert!(part.is_empty(), "it round-trips as the empty Layout it was");

        // A layout changed on the way, its text hidden from detection, does
        // not read back against the set's digest.
        let altered = json.replace("Alice", "Alfie");
        let mut de = serde_json::Deserializer::from_str(&altered);
        let Err(err) = registry.read::<Artifacts, _>(&set.digest(), &mut de) else {
            panic!("an altered layout must not read back");
        };
        assert_eq!(err.kind(), ErrorKind::Integrity);
    }

    /// An entry whose `artifact` field is `null`, or absent entirely, is
    /// dropped, not rejected. An artifact carries no reviewer edits, so a
    /// payload that reconstructs to nothing is treated as "not enriched" (a
    /// re-run re-enriches), matching the unregistered-modality drop. Our own
    /// serializer never emits this; hand-authored input can.
    #[cfg(feature = "image")]
    #[test]
    fn a_null_or_absent_artifact_is_dropped() {
        let registry = Schema::new().with_modality::<Image>();

        for json in [
            r#"{ "source": "0000000000000000000000000000000000000000000000000000000000000000", "parts": [{ "id": [], "modality": "image", "artifact": null }] }"#,
            r#"{ "source": "0000000000000000000000000000000000000000000000000000000000000000", "parts": [{ "id": [], "modality": "image" }] }"#,
            r#"{ "source": "0000000000000000000000000000000000000000000000000000000000000000", "parts": [{ "id": ["p"], "modality": "image", "artifact": null }] }"#,
        ] {
            let mut de = serde_json::Deserializer::from_str(json);
            let set = registry
                .read_unchecked::<Artifacts, _>(&mut de)
                .expect("a null/absent artifact deserializes without error");
            assert!(
                set.part::<Image>(&doc()).is_none(),
                "the document artifact was dropped: {json}",
            );
            assert!(
                set.part::<Image>(&PartId::from("p".to_owned())).is_none(),
                "the part artifact was dropped: {json}",
            );
        }
    }

    /// An entry of a modality with nothing to enrich read back is dropped: it
    /// carries nothing, so the set it reads into has no entry for it.
    #[test]
    fn an_entry_with_nothing_to_enrich_reads_back_as_no_entry() {
        let registry = Schema::new().with_modality::<Keyed>();
        let json = r#"{ "source": "0000000000000000000000000000000000000000000000000000000000000000", "parts": [{ "id": ["core.xml"], "modality": "keyed", "artifact": null }] }"#;
        let mut de = serde_json::Deserializer::from_str(json);
        let set = registry
            .read_unchecked::<Artifacts, _>(&mut de)
            .expect("the entry deserializes");
        assert!(set.is_empty());
    }

    /// An artifact that serializes to `null` reads back as itself, so an
    /// unchanged set restores against the digest it was written with.
    #[test]
    fn a_null_serializing_artifact_restores_against_its_digest() {
        #[derive(
            Debug,
            Clone,
            PartialEq,
            AuditHash,
            serde::Serialize,
            serde::Deserialize
        )]
        #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
        struct Nothing;
        impl ModalityArtifact for Nothing {}

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
        struct Bare;
        impl Modality for Bare {
            type Artifact = Nothing;
            type Data = <Text as Modality>::Data;
            type Location = <Text as Modality>::Location;
            type Replacement = <Text as Modality>::Replacement;

            const NAME: &'static str = "bare";
        }

        impl crate::EraseFlagged for Bare {}

        let set = Artifacts::new(SOURCE).insert_part::<Bare>(doc(), Nothing);
        let registry = Schema::new().with_modality::<Bare>();
        let json = serde_json::to_string(&set).unwrap();
        let mut de = serde_json::Deserializer::from_str(&json);
        let back: Artifacts = registry
            .read(&set.digest(), &mut de)
            .expect("an unchanged set restores");
        assert_eq!(back.part::<Bare>(&doc()), Some(&Nothing));
    }
}
