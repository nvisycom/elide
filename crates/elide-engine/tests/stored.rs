//! A downstream value read through a [`Schema`]: an audit holding a report
//! beside what its second pass replays, digested as one and read back under
//! the registry it is handed.

use elide_core::audit::AuditHash;
use elide_core::entity::Entity;
use elide_core::modality::text::Text;
use elide_core::{Error, ErrorKind, Result};
use elide_engine::PartId;
use elide_engine::report::Report;
#[cfg(feature = "schema")]
use elide_engine::schema::StoredSchema;
use elide_engine::schema::{Schema, SchemaPending, Stored, digest};
#[cfg(feature = "schema")]
use schemars::{Schema as Json, SchemaGenerator, json_schema};
use serde::de::DeserializeSeed;
use serde::{Deserialize, Deserializer, Serialize};

/// A report, and the digest of the source it was made from.
#[derive(Serialize)]
struct Audit {
    source: String,
    report: Report,
}

/// An audit's wire form, its report read after through the registry.
#[derive(Deserialize)]
struct AuditWire {
    source: String,
    report: SchemaPending<Report>,
}

impl Stored for Audit {
    const NAME: &'static str = "elide-engine-tests/audit";

    fn digest_fields(&self) -> Vec<Vec<u8>> {
        vec![
            self.source.as_bytes().to_vec(),
            digest(&self.report).as_bytes().to_vec(),
        ]
    }

    fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self> {
        let wire = AuditWire::deserialize(de).map_err(|e| Error::malformed(e.to_string()))?;
        Ok(Self {
            source: wire.source,
            report: wire.report.read(registry)?,
        })
    }
}

#[cfg(feature = "schema")]
impl StoredSchema for Audit {
    fn schema(registry: &Schema, generator: &mut SchemaGenerator) -> Json {
        let report = registry.json_schema::<Report>(generator);
        json_schema!({
            "type": "object",
            "properties": { "source": { "type": "string" }, "report": report },
            "required": ["source", "report"],
        })
    }
}

fn audit() -> Audit {
    Audit {
        source: "sha256:abc".to_owned(),
        report: Report::new(AuditHash::of_fields([b"a.txt"]))
            .insert_part::<Text>(PartId::root(), vec![Entity::fixture("EMAIL_ADDRESS", 0..4)]),
    }
}

#[test]
fn a_downstream_value_reads_back_against_its_digest() -> Result<()> {
    let audit = audit();
    let expected: AuditHash = digest(&audit);
    let json = serde_json::to_value(&audit).unwrap();
    let schema = Schema::new().with_modality::<Text>();

    let read: Audit = schema.read(&expected, json.clone())?;
    assert_eq!(read.source, audit.source);
    assert_eq!(read.report.digest(), audit.report.digest());

    let mut changed = json;
    changed["source"] = "sha256:def".into();
    let error = schema
        .read::<Audit, _>(&expected, changed)
        .err()
        .expect("a changed source fails its digest");
    assert_eq!(error.kind(), ErrorKind::Integrity);
    Ok(())
}

#[test]
fn a_downstream_value_reads_its_report_under_the_registry_it_is_handed() {
    let json = serde_json::to_value(audit()).unwrap();
    let error = Schema::new()
        .read_unchecked::<Audit, _>(json)
        .err()
        .expect("text is not registered");
    assert_eq!(error.kind(), ErrorKind::MalformedInput);
}

#[cfg(feature = "schema")]
#[test]
fn a_downstream_value_describes_the_registry_in_use() {
    let schema = Schema::new().with_modality::<Text>();
    let json = schema.json_schema::<Audit>(&mut SchemaGenerator::default());
    let report = &json.as_value()["properties"]["report"];
    let mapping = &report["properties"]["parts"]["items"]["discriminator"]["mapping"];
    assert_eq!(mapping.as_object().unwrap().len(), 1);
}

#[test]
fn a_nested_value_reads_in_place_through_the_seed() {
    let report = audit().report;
    let json = serde_json::to_value(&report).unwrap();
    let schema = Schema::new().with_modality::<Text>();
    let read: Report = schema.seed::<Report>().deserialize(json).unwrap();
    assert_eq!(digest(&read), digest(&report));
}
