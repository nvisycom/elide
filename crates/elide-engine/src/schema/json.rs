//! The JSON schema of a [`Report`], a [`Review`], and an [`Artifacts`].
//!
//! It is built from the modalities a [`Schema`] reads, so a schema never
//! advertises a part its registry rejects or leaves out one it reads.
//!
//! All three serialize through a hand-written `Serialize` (their parts are
//! type-erased), so schemars cannot derive these. All three share the
//! `{ parts: [..] }` shape, and each part entry is a union over modalities: its
//! `modality` string fixes the type of what it carries. A `Report` entry
//! carries `entities` (as does an `AppliedReport`, which shares its shape), a
//! `Review` entry its `edits`, and an `Artifacts` entry the single `artifact`
//! for that modality. Every entry also carries the part's `id` (a segment
//! array), so a part is addressed by its full path.
//!
//! Each registered modality describes its own arms, one per wire form, through
//! the [`Describe`] it registers with. An arm is a named schema
//! (`TextReportPart`, `ImageReviewPart`, `AudioArtifactPart`, ...) with
//! `modality` pinned to a `const`, and the union is a `oneOf` over references
//! to them with an OpenAPI `discriminator` on `modality` whose `mapping` names
//! each arm's reference. The `const` alone selects the arm for a JSON Schema
//! validator; the mapping lets an OpenAPI client generator resolve each variant
//! to a named type. A generator that inlines subschemas yields no references,
//! and then the union has no discriminator, which can only map to references. A
//! modality with nothing to enrich has no artifact arm.
//!
//! A [`PartEntity`], one entity of a part, is a single such entry carrying its
//! `entity`, with an arm (`TextEntityPart`, ...) per modality.
//!
//! The [`JsonSchema`] impls describe what [`Schema::builtin`] reads;
//! [`Schema::json_schema`] and [`Schema::part_entity_schema`] describe what
//! any other registry reads.
//!
//! A round-trip test (in [`serde`]'s test module) validates each serialized
//! wire form against its schema, turning any drift into a failing test rather
//! than a lying client.
//!
//! [`Report`]: crate::report::Report
//! [`Review`]: crate::review::Review
//! [`Artifacts`]: crate::report::Artifacts
//! [`PartEntity`]: crate::report::PartEntity
//! [`serde`]: super::serde

use std::any::TypeId;
use std::borrow::Cow;
use std::marker::PhantomData;

use elide_core::audit::AuditDigest;
use elide_core::content::{ContentCategory, ContentClass, HiddenContentPolicy, StrippedBy};
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::NoArtifact;
use schemars::{JsonSchema, Schema as Json, SchemaGenerator, json_schema};
use serde_json::{Map, Value};

use super::{Schema, SerdeModality};
use crate::PartId;
use crate::report::{
    Analyzed, AppliedReport, Artifacts, CharsetItem, PartEntity, Report, StrippedItem,
};
use crate::review::{Edit, Review};

/// How a registered modality describes its part arms, one per wire form.
#[derive(Clone, Copy)]
pub(super) struct Describe {
    report: fn(&mut SchemaGenerator) -> Json,
    review: fn(&mut SchemaGenerator) -> Json,
    artifact: fn(&mut SchemaGenerator) -> Option<Json>,
    entity: fn(&mut SchemaGenerator) -> Json,
}

impl Describe {
    /// How modality `M` describes its arms. A modality with nothing to enrich,
    /// whose artifact is [`NoArtifact`], has no artifact arm: an artifact set
    /// never holds an entry for it.
    pub(super) fn of<M: SerdeModality>() -> Self {
        Self {
            report: |generator| generator.subschema_for::<Arm<ReportPart, M>>(),
            review: |generator| generator.subschema_for::<Arm<ReviewPart, M>>(),
            artifact: |generator| {
                (TypeId::of::<M::Artifact>() != TypeId::of::<NoArtifact>())
                    .then(|| generator.subschema_for::<Arm<ArtifactPart, M>>())
            },
            entity: |generator| generator.subschema_for::<Arm<EntityPart, M>>(),
        }
    }
}

/// What one wire form's part entry carries for modality `M`, besides its `id`
/// and `modality`.
trait Carries<M: SerdeModality> {
    /// The wire form, as it appears in the arm's schema name.
    const FORM: &'static str;
    /// The field the entry carries.
    const FIELD: &'static str;
    /// Whether the entry says what its part's content is, as `class`, left
    /// out for the body.
    const CLASSED: bool = false;

    /// The schema of [`FIELD`].
    ///
    /// [`FIELD`]: Self::FIELD
    fn field(generator: &mut SchemaGenerator) -> Json;
}

/// A [`Report`] entry carries the part's `entities`.
enum ReportPart {}

impl<M: SerdeModality> Carries<M> for ReportPart {
    const CLASSED: bool = true;
    const FIELD: &'static str = "entities";
    const FORM: &'static str = "Report";

    fn field(generator: &mut SchemaGenerator) -> Json {
        let entity = generator.subschema_for::<Entity<M>>();
        json_schema!({ "type": "array", "items": entity })
    }
}

/// A [`Review`] entry carries the part's `edits`.
enum ReviewPart {}

impl<M: SerdeModality> Carries<M> for ReviewPart {
    const FIELD: &'static str = "edits";
    const FORM: &'static str = "Review";

    fn field(generator: &mut SchemaGenerator) -> Json {
        let edit = generator.subschema_for::<Edit<M>>();
        json_schema!({ "type": "array", "items": edit })
    }
}

/// An [`Artifacts`] entry carries the part's one `artifact`: an image's
/// `Layout`, an audio clip's `Transcription`.
enum ArtifactPart {}

impl<M: SerdeModality> Carries<M> for ArtifactPart {
    const FIELD: &'static str = "artifact";
    const FORM: &'static str = "Artifact";

    fn field(generator: &mut SchemaGenerator) -> Json {
        generator.subschema_for::<M::Artifact>()
    }
}

/// A [`PartEntity`] carries its one `entity`.
enum EntityPart {}

impl<M: SerdeModality> Carries<M> for EntityPart {
    const FIELD: &'static str = "entity";
    const FORM: &'static str = "Entity";

    fn field(generator: &mut SchemaGenerator) -> Json {
        generator.subschema_for::<Entity<M>>()
    }
}

/// The `{ id: [string..], modality: "<name>", <field>: .. }` arm of form `F`
/// for modality `M`, named `{M}{F}Part`, with `modality` pinned to a `const`.
/// `id` is the part's full [`PartId`] path as a segment array.
struct Arm<F, M>(PhantomData<(F, M)>);

impl<F: Carries<M>, M: SerdeModality> JsonSchema for Arm<F, M> {
    fn schema_name() -> Cow<'static, str> {
        format!("{}{}Part", M::schema_name(), F::FORM).into()
    }

    fn schema_id() -> Cow<'static, str> {
        format!("{}::{}Part<{}>", module_path!(), F::FORM, M::schema_id()).into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Json {
        let mut schema = json_schema!({
            "type": "object",
            "properties": {
                "id": generator.subschema_for::<PartId>(),
                "modality": { "type": "string", "const": M::NAME },
                (F::FIELD): F::field(generator),
            },
            "required": ["id", "modality", F::FIELD],
        });
        if F::CLASSED {
            let class = generator.subschema_for::<ContentClass>().to_value();
            if let Some(properties) = schema
                .get_mut("properties")
                .and_then(serde_json::Value::as_object_mut)
            {
                properties.insert("class".to_owned(), class);
            }
        }
        schema
    }
}

/// The union of the arms `arm` picks from each modality `registry` reads.
///
/// A `oneOf` with a `discriminator` on `modality` mapping each value to its
/// arm's reference when every arm is one. With no arm, no part matches.
fn union(
    registry: &Schema,
    generator: &mut SchemaGenerator,
    arm: impl Fn(Describe, &mut SchemaGenerator) -> Option<Json>,
) -> Json {
    let arms: Vec<(&str, Json)> = registry
        .entries()
        .into_iter()
        .filter_map(|(modality, entry)| Some((modality, arm(entry.describe, generator)?)))
        .collect();
    if arms.is_empty() {
        return Json::from(false);
    }
    let mapping: Option<Map<String, Value>> = arms
        .iter()
        .map(|(modality, arm)| {
            let reference = arm.get("$ref")?.as_str()?;
            Some(((*modality).to_owned(), reference.into()))
        })
        .collect();
    let one_of: Vec<Json> = arms.into_iter().map(|(_, arm)| arm).collect();
    match mapping {
        Some(mapping) => json_schema!({
            "oneOf": one_of,
            "discriminator": { "propertyName": "modality", "mapping": mapping },
        }),
        None => json_schema!({ "oneOf": one_of }),
    }
}

/// The schema of a [`Report`] whose parts `registry` reads.
pub(super) fn report(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
    let part = union(registry, generator, |describe, generator| {
        Some((describe.report)(generator))
    });

    // `id` is the report's identity, a UUID the digest covers, and `source`
    // its document's source, the digest of its bytes and decode policy. The
    // rest is what the last walk saw (the policy, the format, the engine, the
    // hidden content stripped, the charset each text part not in UTF-8 was
    // read in) and how far the analysis reached (the labels in
    // scope, what analyzed each modality, the parts nothing analyzed), which
    // the digest covers too.
    json_schema!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "format": "uuid" },
            "source": generator.subschema_for::<AuditDigest>(),
            "policy": generator.subschema_for::<HiddenContentPolicy>(),
            "format": { "type": "string" },
            "engine": { "type": "string" },
            "in_scope": { "type": "array", "items": generator.subschema_for::<LabelRef>() },
            "analyzed": { "type": "array", "items": generator.subschema_for::<Analyzed>() },
            "parts": { "type": "array", "items": part },
            "stripped": { "type": "array", "items": generator.subschema_for::<StrippedItem>() },
            "charsets": { "type": "array", "items": generator.subschema_for::<CharsetItem>() },
            "unanalyzed": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": generator.subschema_for::<PartId>(),
                        "modality": { "type": "string" },
                    },
                    "required": ["id", "modality"],
                },
            },
        },
        "required": ["id", "source", "parts"],
    })
}

/// The schema of a [`Review`] whose parts `registry` reads.
pub(super) fn review(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
    let part = union(registry, generator, |describe, generator| {
        Some((describe.review)(generator))
    });

    // `against` is the digest of the report the review was made against.
    json_schema!({
        "type": "object",
        "properties": {
            "against": generator.subschema_for::<AuditDigest>(),
            "parts": { "type": "array", "items": part },
        },
        "required": ["against", "parts"],
    })
}

/// The schema of a [`PartEntity`] of a part `registry` reads.
pub(super) fn part_entity(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
    union(registry, generator, |describe, generator| {
        Some((describe.entity)(generator))
    })
}

/// The schema of an [`Artifacts`] whose parts `registry` reads.
pub(super) fn artifact_set(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
    let part = union(registry, generator, |describe, generator| {
        (describe.artifact)(generator)
    });

    json_schema!({
        "type": "object",
        "properties": {
            "source": generator.subschema_for::<AuditDigest>(),
            "parts": { "type": "array", "items": part },
        },
        "required": ["source", "parts"],
    })
}

impl JsonSchema for PartId {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "PartId".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Json {
        json_schema!({
            "type": "array",
            "items": { "type": "string" },
        })
    }
}

impl JsonSchema for StrippedItem {
    fn schema_name() -> Cow<'static, str> {
        "StrippedItem".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::StrippedItem").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Json {
        json_schema!({
            "type": "object",
            "properties": {
                "id": generator.subschema_for::<PartId>(),
                "category": generator.subschema_for::<ContentCategory>(),
                "class": generator.subschema_for::<ContentClass>(),
                "count": { "type": "integer", "minimum": 1 },
                "stripped_by": generator.subschema_for::<StrippedBy>(),
            },
            "required": ["id", "category", "class", "count", "stripped_by"],
        })
    }
}

impl JsonSchema for AppliedReport {
    fn schema_name() -> Cow<'static, str> {
        "AppliedReport".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::AppliedReport").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Json {
        Schema::builtin().json_schema::<Self>(generator)
    }
}

impl JsonSchema for Report {
    fn schema_name() -> Cow<'static, str> {
        "Report".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::Report").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Json {
        Schema::builtin().json_schema::<Self>(generator)
    }
}

impl JsonSchema for PartEntity<'_> {
    fn schema_name() -> Cow<'static, str> {
        "PartEntity".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::PartEntity").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Json {
        Schema::builtin().part_entity_schema(generator)
    }
}

impl JsonSchema for Review {
    fn schema_name() -> Cow<'static, str> {
        "Review".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::Review").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Json {
        Schema::builtin().json_schema::<Self>(generator)
    }
}

impl JsonSchema for Artifacts {
    fn schema_name() -> Cow<'static, str> {
        "Artifacts".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::Artifacts").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Json {
        Schema::builtin().json_schema::<Self>(generator)
    }
}

#[cfg(test)]
mod tests {
    use elide_core::modality::Modality;
    use elide_core::modality::text::{Text, Tokens};
    use schemars::generate::SchemaSettings;

    use super::*;
    use crate::report::test_support::{Keyed, SOURCE, doc};
    use crate::schema::StoredSchema;

    /// The `parts` union of `T`'s schema as `registry` describes it, with the
    /// definitions it refers to, generated under `settings`.
    fn parts_union<T: StoredSchema>(
        registry: &Schema,
        settings: SchemaSettings,
    ) -> (Value, Map<String, Value>) {
        let mut generator = settings.into_generator();
        let schema = registry.json_schema::<T>(&mut generator).to_value();
        let definitions = generator.take_definitions(true);
        (schema["properties"]["parts"]["items"].clone(), definitions)
    }

    /// The [`PartEntity`] union as `registry` describes it, with the
    /// definitions it refers to, generated under `settings`.
    fn entity_union(registry: &Schema, settings: SchemaSettings) -> (Value, Map<String, Value>) {
        let mut generator = settings.into_generator();
        let schema = registry.part_entity_schema(&mut generator).to_value();
        (schema, generator.take_definitions(true))
    }

    /// Whether definitions live under `$defs` or, as an OpenAPI 3.1 document
    /// keeps them, under `components/schemas`, each wire form's union maps
    /// every arm's `modality` to a reference that resolves to that arm, so a
    /// client generator names each variant.
    #[test]
    fn every_discriminator_maps_to_its_arm() {
        let mut openapi = SchemaSettings::draft2020_12();
        openapi.definitions_path = "#/components/schemas/".into();
        let registry = Schema::builtin();
        for (settings, prefix) in [
            (SchemaSettings::draft2020_12(), "#/$defs/"),
            (openapi, "#/components/schemas/"),
        ] {
            for (union, definitions) in [
                parts_union::<Report>(&registry, settings.clone()),
                parts_union::<Review>(&registry, settings.clone()),
                parts_union::<Artifacts>(&registry, settings.clone()),
                entity_union(&registry, settings),
            ] {
                let discriminator = &union["discriminator"];
                assert_eq!(discriminator["propertyName"], "modality", "{union:#}");
                let mapping = discriminator["mapping"].as_object().unwrap();
                let one_of = union["oneOf"].as_array().unwrap();
                assert_eq!(mapping.len(), one_of.len());
                for (modality, reference) in mapping {
                    let name = reference.as_str().unwrap().strip_prefix(prefix).unwrap();
                    let arm = &definitions[name];
                    assert_eq!(arm["properties"]["modality"]["const"], *modality);
                    assert!(one_of.contains(&serde_json::json!({ "$ref": reference })));
                }
            }
        }
    }

    /// A schema has an arm for each modality its registry reads, and none for
    /// any other.
    #[test]
    fn a_schema_describes_what_its_registry_reads() {
        let text = Schema::new().with_modality::<Text>();
        let (union, definitions) = parts_union::<Report>(&text, SchemaSettings::draft2020_12());
        let mapping = union["discriminator"]["mapping"].as_object().unwrap();
        assert_eq!(mapping.keys().collect::<Vec<_>>(), ["text"]);
        assert!(
            definitions.contains_key("TextReportPart"),
            "{definitions:#?}"
        );
        assert!(!definitions.contains_key("KeyedReportPart"));

        let both = text.with_modality::<Keyed>();
        let (union, _) = parts_union::<Review>(&both, SchemaSettings::draft2020_12());
        let mapping = union["discriminator"]["mapping"].as_object().unwrap();
        assert_eq!(mapping.keys().collect::<Vec<_>>(), ["keyed", "text"]);
    }

    /// A modality with nothing to enrich has no artifact arm, so a generated
    /// client sees no entry for it in an artifact set.
    #[test]
    fn a_modality_with_nothing_to_enrich_has_no_artifact_arm() {
        let registry = Schema::new()
            .with_modality::<Text>()
            .with_modality::<Keyed>();
        let (union, definitions) =
            parts_union::<Artifacts>(&registry, SchemaSettings::draft2020_12());
        let mapping = union["discriminator"]["mapping"].as_object().unwrap();
        assert_eq!(mapping.keys().collect::<Vec<_>>(), ["text"]);
        assert!(
            definitions.contains_key("TextArtifactPart"),
            "{definitions:#?}"
        );
    }

    /// The whole schema of `T` as `registry` describes it, its definitions
    /// inlined under `$defs`, to validate against.
    fn root_schema<T: StoredSchema>(registry: &Schema) -> Value {
        let mut generator = SchemaSettings::draft2020_12().into_generator();
        let mut schema = registry.json_schema::<T>(&mut generator).to_value();
        schema["$defs"] = Value::Object(generator.take_definitions(true));
        schema
    }

    /// A modality of the caller's own is described by the registry that reads
    /// it: its part validates against that registry's schema, and the built-in
    /// schema, whose registry would not read it, rejects it.
    #[test]
    fn a_registered_modality_of_your_own_is_described() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, schemars::JsonSchema)]
        struct Notes;
        impl Modality for Notes {
            type Artifact = <Text as Modality>::Artifact;
            type Data = <Text as Modality>::Data;
            type Location = <Text as Modality>::Location;
            type Replacement = <Text as Modality>::Replacement;

            const NAME: &'static str = "notes";
        }

        impl crate::EraseFlagged for Notes {}

        let set = Artifacts::new(SOURCE).insert_part::<Notes>(doc(), Tokens::default());
        let json = serde_json::to_value(&set).unwrap();

        let notes = root_schema::<Artifacts>(&Schema::new().with_modality::<Notes>());
        if let Err(e) = jsonschema::validate(&notes, &json) {
            panic!("a notes part does not match its registry's schema: {e}\n{json:#}");
        }
        let builtin = root_schema::<Artifacts>(&Schema::builtin());
        assert!(jsonschema::validate(&builtin, &json).is_err());
    }

    /// A registry that reads no modality admits no part.
    #[test]
    fn an_empty_registry_admits_no_part() {
        let (union, _) = parts_union::<Report>(&Schema::new(), SchemaSettings::draft2020_12());
        assert_eq!(union, Value::Bool(false));
    }

    /// A generator that inlines subschemas leaves no reference to map, so the
    /// union has no discriminator.
    #[test]
    fn an_inlined_union_has_no_discriminator() {
        let mut settings = SchemaSettings::draft2020_12();
        settings.inline_subschemas = true;
        let (union, _) = parts_union::<Report>(&Schema::builtin(), settings);
        assert!(union.get("discriminator").is_none(), "{union:#}");
        assert!(union["oneOf"][0]["properties"]["modality"]["const"].is_string());
    }
}
