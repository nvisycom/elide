//! [`Schema`]: the modalities a serialized analysis view may hold.
//!
//! A serialized [`Report`], [`AppliedReport`], [`Review`], or [`Artifacts`]
//! holds only these, and the schema says how each is read back. A group's wire
//! form drops its concrete modality type (tagged only by [`Modality::NAME`]),
//! and deserialization is not object-safe, so the concrete type is recovered
//! from a parser registered here per modality name. The seed visitors that
//! drive the buffered `{ parts: [..] }` traversal live in [`serde`]; this
//! module owns the parsers they route through.
//!
//! [`Modality::NAME`]: elide_core::modality::Modality::NAME
//! [`serde`]: super::serde

use std::any::TypeId;
use std::collections::HashMap;

#[cfg(feature = "audio")]
use elide_audio::modality::Audio;
use elide_core::audit::{AuditDigest, AuditHasher};
use elide_core::entity::Entity;
#[cfg(feature = "tabular")]
use elide_core::modality::tabular::Tabular;
use elide_core::modality::text::Text;
use elide_core::{Error, Result};
#[cfg(feature = "image")]
use elide_image::modality::Image;
#[cfg(feature = "schema")]
use schemars::{Schema as Json, SchemaGenerator};
use serde::de::{DeserializeSeed, Deserializer};

use super::SerdeModality;
#[cfg(feature = "schema")]
use super::digest::StoredSchema;
use super::digest::{Stored, digest, write_parts};
#[cfg(feature = "schema")]
use super::json::{self, Describe};
use super::nested::StoredSeed;
use super::serde::{ArtifactSetSeed, ReportSeed, ReviewSeed};
use crate::report::{AppliedReport, ArtifactGroup, Artifacts, EntityGroup, Report};
use crate::review::{Edit, EditGroup, Review};

/// Parses one erased value as the concrete `T` a modality registered: its
/// entities, its review edits, or its artifact.
pub(super) type Parser<T> =
    fn(&mut dyn erased_serde::Deserializer<'_>) -> Result<T, erased_serde::Error>;

/// What a registered modality contributes to reconstruction: how to parse its
/// entities, its review edits, and its artifact, and the modality's [`TypeId`],
/// which the artifact set stores for the apply path. With the `schema` feature,
/// also how to describe its parts.
#[derive(Clone, Copy)]
pub(super) struct ModalityEntry {
    pub(super) parse_entities: Parser<Box<dyn EntityGroup>>,
    pub(super) parse_edits: Parser<Box<dyn EditGroup>>,
    pub(super) parse_artifact: Parser<Box<dyn ArtifactGroup>>,
    pub(super) type_id: TypeId,
    #[cfg(feature = "schema")]
    pub(super) describe: Describe,
}

/// Reads a serialized [`Report`], [`AppliedReport`], [`Review`], or
/// [`Artifacts`] back.
///
/// It reads each part as one of the modalities registered with it.
///
/// A report's wire form tags each group with its modality name but not the
/// concrete type, and deserialization is not object-safe, so a bare
/// `Report: Deserialize` is impossible. Register the modalities the report may
/// contain with [`with_modality`], keep the report's [digest] when it is
/// written, then [`read`] it against that digest. The modalities registered
/// here need only cross the wire, as a [`SerdeModality`]; they need no
/// pipeline, so a review layer can rebuild a report to show without the engine
/// that produced it. Build one with [`new`] or [`builtin`], or use the one an
/// [`Orchestrator`] keeps for its registered modalities
/// ([`Orchestrator::schema`]). With the `schema` feature, [`json_schema`]
/// describes what it reads.
///
/// ```
/// use elide_core::audit::AuditHash;
/// use elide_core::modality::text::Text;
/// use elide_engine::report::Report;
/// use elide_engine::schema::Schema;
///
/// let schema = Schema::new().with_modality::<Text>();
///
/// let written = Report::new("the document's bytes".digest());
/// let digest = written.digest();
/// let json = serde_json::to_string(&written)?;
///
/// let report: Report = schema.read(&digest, &mut serde_json::Deserializer::from_str(&json))?;
/// assert_eq!(report.digest(), written.digest());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`with_modality`]: Self::with_modality
/// [`read`]: Self::read
/// [`Orchestrator`]: crate::Orchestrator
/// [`Orchestrator::schema`]: crate::Orchestrator::schema
/// [digest]: Report::digest
/// [`new`]: Self::new
/// [`builtin`]: Self::builtin
/// [`json_schema`]: Self::json_schema
#[derive(Default)]
pub struct Schema {
    entries: HashMap<&'static str, ModalityEntry>,
}

impl Schema {
    /// A schema with no modalities registered.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A schema with every built-in modality compiled in registered: text,
    /// and image, audio, and tabular with their features.
    #[must_use]
    pub fn builtin() -> Self {
        let schema = Self::new().with_modality::<Text>();
        #[cfg(feature = "image")]
        let schema = schema.with_modality::<Image>();
        #[cfg(feature = "audio")]
        let schema = schema.with_modality::<Audio>();
        #[cfg(feature = "tabular")]
        let schema = schema.with_modality::<Tabular>();
        schema
    }

    /// Register modality `M`, so a group tagged with its name deserializes as
    /// it: its entities as `Vec<Entity<M>>`, its artifact as `M::Artifact`.
    ///
    /// # Panics
    ///
    /// When another modality is registered under `M`'s [name].
    ///
    /// [name]: elide_core::modality::Modality::NAME
    #[must_use]
    pub fn with_modality<M>(mut self) -> Self
    where
        M: SerdeModality,
    {
        self.register::<M>();
        self
    }

    /// Register modality `M` in place, keyed by its name.
    ///
    /// # Panics
    ///
    /// When another modality type is registered under `M`'s [name]: a report
    /// names each part's modality by it, so one name for two would read either
    /// as the other.
    ///
    /// [name]: elide_core::modality::Modality::NAME
    pub(crate) fn register<M>(&mut self)
    where
        M: SerdeModality,
    {
        assert!(
            self.entries
                .get(M::NAME)
                .is_none_or(|known| known.type_id == TypeId::of::<M>()),
            "two modalities are named `{}`: a modality's name must be unique",
            M::NAME
        );
        self.entries.insert(
            M::NAME,
            ModalityEntry {
                parse_entities: |de| {
                    let entities: Vec<Entity<M>> = erased_serde::deserialize(de)?;
                    Ok(Box::new(entities) as Box<dyn EntityGroup>)
                },
                parse_edits: |de| {
                    let edits: Vec<Edit<M>> = erased_serde::deserialize(de)?;
                    Ok(Box::new(edits) as Box<dyn EditGroup>)
                },
                parse_artifact: |de| {
                    let artifact: M::Artifact = erased_serde::deserialize(de)?;
                    Ok(Box::new(artifact) as Box<dyn ArtifactGroup>)
                },
                type_id: TypeId::of::<M>(),
                #[cfg(feature = "schema")]
                describe: Describe::of::<M>(),
            },
        );
    }

    /// Every registered name and entry, ordered by name.
    #[cfg(feature = "schema")]
    pub(super) fn entries(&self) -> Vec<(&'static str, ModalityEntry)> {
        let mut entries: Vec<_> = self
            .entries
            .iter()
            .map(|(&name, &entry)| (name, entry))
            .collect();
        entries.sort_unstable_by_key(|&(name, _)| name);
        entries
    }

    /// The registered name and entry for `modality`, or `None` if it is not
    /// registered.
    pub(super) fn entry(&self, modality: &str) -> Option<(&'static str, ModalityEntry)> {
        self.entries
            .get_key_value(modality)
            .map(|(&name, &entry)| (name, entry))
    }

    /// Read a [`Stored`] value (a [`Report`], [`Review`], [`Artifacts`], or a
    /// downstream value) back and check it against `expected`, the digest it
    /// had when it was written, routing each part to its registered modality.
    ///
    /// Each entity's trail verifies on its own, but whoever carries a report
    /// can still rewrite an entity whole, cut a trail back to an earlier event,
    /// change a label or location beside its trail, or drop an entity; a review
    /// can lose an edit on the way, and an artifact set can change what
    /// re-analysis reads. The digest catches each of these, as long as it is
    /// kept where the carrier cannot change it: on the side that wrote the
    /// value, in a write-once store, or signed with a key the deployment holds.
    /// For a report, every entity's audit trail must verify as well.
    ///
    /// A part naming an unregistered modality is handled by what dropping it
    /// would cost. An empty one is skipped, since nothing is lost (as
    /// [`analyze`] ignores a part whose modality has no pipeline). A report or
    /// review part that is not empty is an error, since its entities would go
    /// unredacted, or its edits unapplied. An artifact is skipped, which the
    /// digest then reports, so register every modality the writer had.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`] if the payload is malformed: a part carries entities
    /// or edits under an unregistered modality, a trail does not verify, or an
    /// entity says what its trail does not; [`Integrity`] if the value's digest
    /// is not `expected`.
    ///
    /// [`analyze`]: crate::Orchestrator::analyze
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    /// [`Integrity`]: elide_core::ErrorKind::Integrity
    pub fn read<'de, T, D>(&self, expected: &AuditDigest, deserializer: D) -> Result<T>
    where
        T: Stored,
        D: Deserializer<'de>,
    {
        let value = self.read_unchecked(deserializer)?;
        if digest(&value) != *expected {
            return Err(Error::integrity(format!(
                "the {} does not match its digest: it was changed after it was written",
                T::NAME
            )));
        }
        Ok(value)
    }

    /// Read a [`Stored`] value back without checking its digest: how a
    /// downstream value holding a report reads it, under the registry it is
    /// handed.
    ///
    /// A report's trails still verify, and each entity must still agree with
    /// its trail, but nothing catches a trail cut back to an earlier event, an
    /// entity or edit dropped, or an artifact altered. For a value only shown,
    /// or one that never left the side that reads it; read one that crossed to
    /// where its carrier could change it with [`read`].
    ///
    /// # Errors
    ///
    /// As [`read`], less the digest.
    ///
    /// [`read`]: Self::read
    pub fn read_unchecked<'de, T, D>(&self, deserializer: D) -> Result<T>
    where
        T: Stored,
        D: Deserializer<'de>,
    {
        T::parse(self, deserializer)
    }

    /// The [`DeserializeSeed`] that reads a [`Stored`] value under this schema,
    /// without checking its digest: how a hand-written visitor reads a nested
    /// value (an audit's report) in place, in one pass.
    #[must_use]
    pub fn seed<T: Stored>(&self) -> StoredSeed<'_, T> {
        StoredSeed::new(self)
    }

    /// The JSON schema of a [`StoredSchema`] value this schema reads: an arm
    /// for each part of a registered modality, and none for any other.
    ///
    /// The [`JsonSchema`] impls describe what a [`builtin`] schema reads. A
    /// deployment that registers a modality of its own, or not every built-in
    /// one, describes what it accepts with this instead.
    ///
    /// ```
    /// use elide_core::modality::text::Text;
    /// use elide_engine::report::Report;
    /// use elide_engine::schema::Schema;
    /// use schemars::SchemaGenerator;
    ///
    /// let schema = Schema::new().with_modality::<Text>();
    /// let json = schema.json_schema::<Report>(&mut SchemaGenerator::default());
    /// let mapping = &json.as_value()["properties"]["parts"]["items"]["discriminator"]["mapping"];
    /// assert_eq!(mapping.as_object().unwrap().len(), 1);
    /// ```
    ///
    /// [`JsonSchema`]: schemars::JsonSchema
    /// [`builtin`]: Self::builtin
    #[cfg(feature = "schema")]
    #[cfg_attr(docsrs, doc(cfg(feature = "schema")))]
    #[must_use]
    pub fn json_schema<T: StoredSchema>(&self, generator: &mut SchemaGenerator) -> Json {
        T::schema(self, generator)
    }

    /// The JSON schema of a [`PartEntity`] in a report this registry reads: a
    /// union with an arm for each registered modality, discriminated on
    /// `modality`, each carrying that modality's entity.
    ///
    /// The [`JsonSchema`] impl of [`PartEntity`] describes what a [`builtin`]
    /// schema reads.
    ///
    /// ```
    /// use elide_core::modality::text::Text;
    /// use elide_engine::schema::Schema;
    /// use schemars::SchemaGenerator;
    ///
    /// let schema = Schema::new().with_modality::<Text>();
    /// let json = schema.part_entity_schema(&mut SchemaGenerator::default());
    /// let mapping = &json.as_value()["discriminator"]["mapping"];
    /// assert_eq!(mapping.as_object().unwrap().len(), 1);
    /// ```
    ///
    /// [`PartEntity`]: crate::report::PartEntity
    /// [`JsonSchema`]: schemars::JsonSchema
    /// [`builtin`]: Self::builtin
    #[cfg(feature = "schema")]
    #[cfg_attr(docsrs, doc(cfg(feature = "schema")))]
    #[must_use]
    pub fn part_entity_schema(&self, generator: &mut SchemaGenerator) -> Json {
        json::part_entity(self, generator)
    }
}

/// Run `seed` over `deserializer`, a malformed payload an error of kind
/// [`MalformedInput`].
///
/// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn parse<'de, S, D>(seed: S, deserializer: D) -> Result<S::Value>
where
    S: DeserializeSeed<'de>,
    D: Deserializer<'de>,
{
    seed.deserialize(deserializer)
        .map_err(|e| Error::malformed(e.to_string()))
}

impl Stored for Report {
    const NAME: &'static str = "report";

    /// Fold the fields the report's digest covers into `hasher`: its id and
    /// its source, then each part with entities, by path, with its modality,
    /// its class, and its entities' digests by id, then what the walk saw and
    /// how far the analysis reached.
    fn digest_fields(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.id).write(&self.source);
        let parts: Vec<_> = self
            .parts
            .iter()
            .filter(|(_, part)| !part.entities.is_empty())
            .map(|(id, part)| {
                let body = (part.class, part.entities.digests());
                (id, part.entities.modality_name(), body)
            })
            .collect();
        write_parts(
            hasher,
            parts
                .iter()
                .map(|(id, modality, digests)| (*id, *modality, digests)),
        );
        hasher.write(&self.walk).write(&self.coverage);
    }

    fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self> {
        parse(ReportSeed::new(registry), de)
    }
}

#[cfg(feature = "schema")]
impl StoredSchema for Report {
    fn schema(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
        json::report(registry, generator)
    }
}

impl Stored for AppliedReport {
    const NAME: &'static str = "applied report";

    fn digest_fields(&self, hasher: &mut AuditHasher) {
        <Report as Stored>::digest_fields(&self.0, hasher);
    }

    fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self> {
        <Report as Stored>::parse(registry, de).map(Self)
    }
}

#[cfg(feature = "schema")]
impl StoredSchema for AppliedReport {
    fn schema(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
        json::report(registry, generator)
    }
}

impl Stored for Review {
    const NAME: &'static str = "review";

    /// Fold the fields the review's digest covers into `hasher`: the report's
    /// digest, then each part by path with its modality and its edits in
    /// order. Parts are ordered by path, as they apply independently.
    fn digest_fields(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.against);
        // An empty group is left out, as a schema drops one whose modality
        // it does not know.
        write_parts(
            hasher,
            self.parts
                .iter()
                .filter(|(_, edits)| !edits.is_empty())
                .map(|(id, edits)| (id, edits.modality_name(), &**edits)),
        );
    }

    fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self> {
        parse(ReviewSeed::new(registry), de)
    }
}

#[cfg(feature = "schema")]
impl StoredSchema for Review {
    fn schema(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
        json::review(registry, generator)
    }
}

impl Stored for Artifacts {
    const NAME: &'static str = "artifact set";

    /// Fold the fields the set's digest covers into `hasher`: its source, then
    /// each part by path, with its modality and its artifact.
    fn digest_fields(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.source);
        write_parts(
            hasher,
            self.parts
                .iter()
                .map(|(id, entry)| (id, entry.modality.name, &*entry.artifact)),
        );
    }

    fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self> {
        parse(ArtifactSetSeed::new(registry), de)
    }
}

#[cfg(feature = "schema")]
impl StoredSchema for Artifacts {
    fn schema(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
        json::artifact_set(registry, generator)
    }
}

#[cfg(test)]
mod tests {
    use elide_core::modality::Modality;
    use elide_core::modality::text::{TextData, TextLocation, TextReplacement, Tokens};
    #[cfg(feature = "schema")]
    use schemars::JsonSchema;

    use super::*;

    /// A modality that claims text's name.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "schema", derive(JsonSchema))]
    struct Impostor;

    impl Modality for Impostor {
        type Artifact = Tokens;
        type Data = TextData;
        type Location = TextLocation;
        type Replacement = TextReplacement;

        const NAME: &'static str = Text::NAME;
    }

    impl crate::EraseFlagged for Impostor {}

    #[test]
    fn registering_a_modality_again_does_not_panic() {
        let _ = Schema::new()
            .with_modality::<Text>()
            .with_modality::<Text>();
    }

    #[test]
    #[should_panic(expected = "two modalities are named `text`")]
    fn two_modalities_under_one_name_panic() {
        let _ = Schema::new()
            .with_modality::<Text>()
            .with_modality::<Impostor>();
    }
}
