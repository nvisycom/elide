//! [`Report`]: the detected-but-not-yet-applied entities of a document,
//! reviewed per part before [`anonymize_with`].
//!
//! Detection (`analyze`) and redaction (`anonymize_with`) are split so a
//! reviewer can inspect the entities in between and say what to change through
//! a [`Review`](crate::review::Review): suppress a false positive, include a missed
//! one, relabel or relocate a finding, each recorded on the entity's audit
//! trail. A document's entities span several coordinate systems (its own
//! modality, plus every container part's), so the report keeps them
//! separated: every part's entities are keyed by its [`PartId`] path, each
//! read through a typed accessor. There is no distinct "body", the document's
//! own content is simply the [root](PartId::root) part.
//!
//! The report serializes to a part-list view, `{ "source": "<hex>", parts: [
//! { "id": ["word/media/image1.png"], .. } ] }`,
//! so an external consumer (a review UI) can identify which part each entity
//! belongs to. The path is a segment array (never string-joined); each entity
//! carries its own id, label, location, and confidence.
//!
//! The type-erased storage ([`EntityGroup`]) lives in `group`, and the serde
//! wire view in [`schema`](crate::schema). Each entity carries its
//! own tamper-evident audit trail ([`AuditLog`]) natively, so there is no
//! separate document-level audit type.
//!
//! [`AuditLog`]: elide_core::audit::AuditLog
//! [`anonymize_with`]: crate::Orchestrator::anonymize_with

use std::collections::BTreeMap;

use elide_codec::Document;
use elide_core::audit::AuditHash;
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::Modality;
use elide_core::redaction::{HiddenContent, HiddenContentKind, HiddenContentPolicy};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use super::coverage::{Analyzed, Coverage};
use super::group::EntityGroup;
use super::parts::Parts;
use crate::PartId;
use crate::schema::{coverage_fields, digest, part_fields, stripped_fields, walk_fields};

/// The detected entities of one document, reviewed before it is applied.
///
/// Returned by [`analyze`] and consumed by [`anonymize_with`]. It carries its
/// document's [source](Self::source), so it is applied to that document
/// alone; every part, the document's own content (the
/// [root](PartId::root)) and every container part within it, is keyed by its
/// [`PartId`] path, and read through [`parts`](Self::parts).
///
/// A report changes only through a [`Review`](crate::review::Review) applied by
/// [`Orchestrator::review`], which checks each edit against the
/// orchestrator's [`ReviewPolicy`](crate::review::ReviewPolicy) and records it on the entities' own audit
/// trails, so the report carries every decision to [`anonymize_with`] and to
/// whoever audits it after.
///
/// A report is **pure entity data**: it carries no live document state, so
/// it can be built from scratch ([`new`] + [`insert_part`]), serialized to a
/// part-list `{ parts: [..] }` view, stored, and read back against its
/// [digest](Self::digest) with a [`Schema`](crate::schema::Schema). [`anonymize_with`]
/// re-decodes each part from the container it is applied to, so a rebuilt
/// report redacts just as a freshly-analyzed one does.
///
/// [`analyze`]: crate::Orchestrator::analyze
/// [`anonymize_with`]: crate::Orchestrator::anonymize_with
/// [`Orchestrator::review`]: crate::Orchestrator::review
/// [`new`]: Report::new
/// [`insert_part`]: Report::insert_part
#[must_use = "a report is the record of what was found and, once applied, of what was redacted"]
pub struct Report {
    /// The report's identity, minted when it is created and kept across
    /// reviews and round trips, so two reports with the same findings (or
    /// none) never share a digest, and a review of one never applies to the
    /// other.
    pub(crate) id: Uuid,
    /// Its document's source.
    pub(crate) source: AuditHash,
    /// Every part's entities (a `Vec<Entity<M>>` of the part's modality), keyed
    /// by its [`PartId`] path. The document's own content is the root;
    /// container parts nest below.
    pub(crate) parts: BTreeMap<PartId, Box<dyn EntityGroup>>,
    /// What the last walk over the document saw: the hidden content
    /// stripped, the policy, the format, and the engine.
    pub(crate) walk: WalkRecord,
    /// How far the analysis reached: the labels in scope, what each modality
    /// was analyzed by, and the parts nothing analyzed. Applying the report
    /// carries it as it was.
    pub(crate) coverage: Coverage,
}

/// The version of the engine that walked the document.
pub(crate) const ENGINE: &str = env!("CARGO_PKG_VERSION");

/// What one walk over the document saw, which the report keeps whole until
/// the next walk replaces it.
#[derive(Debug, Default)]
pub(crate) struct WalkRecord {
    /// The hidden content stripped.
    pub(crate) stripped: StrippedRecord,
    /// The policy the document's hidden content was handled under.
    pub(crate) policy: HiddenContentPolicy,
    /// The document's format, as its [`FormatId`](elide_codec::FormatId)
    /// names it; empty until a walk.
    pub(crate) format: String,
    /// The version of the engine that walked it; empty until a walk.
    pub(crate) engine: String,
}

/// The hidden content a walk saw stripped, keyed by part and item, with how
/// many. Each walk builds its own and hands it to the report whole.
#[derive(Debug, Default)]
pub(crate) struct StrippedRecord(BTreeMap<(PartId, HiddenContent), usize>);

impl StrippedRecord {
    /// Record `count` of `content` stripped from `part`.
    pub(crate) fn record(&mut self, part: PartId, content: HiddenContent, count: usize) {
        if count > 0 {
            *self.0.entry((part, content)).or_default() += count;
        }
    }

    /// The record a stripped section lists, as it was written: one entry per
    /// part and item, each with a count of at least one, so none is added to
    /// another.
    ///
    /// # Errors
    ///
    /// A message naming an item listed with no count, or twice for one part.
    pub(crate) fn from_items(items: Vec<StrippedItem>) -> Result<Self, String> {
        let mut record = Self::default();
        for item in items {
            if item.count == 0 {
                return Err(format!(
                    "stripped item `{:?}` of part `{}` has no count",
                    item.content, item.part
                ));
            }
            if record.0.contains_key(&(item.part.clone(), item.content)) {
                return Err(format!(
                    "stripped item `{:?}` of part `{}` is listed twice",
                    item.content, item.part
                ));
            }
            record.record(item.part, item.content, item.count);
        }
        Ok(record)
    }

    /// Every record, ordered by part then item.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&PartId, &HiddenContent, usize)> {
        self.0
            .iter()
            .map(|((part, content), &count)| (part, content, count))
    }
}

/// One item of hidden content stripped from a document: where, what, how many.
///
/// As a [`Report`] records it. Never the stripped value itself, so the report
/// can be shared without shipping what was removed. It serializes as
/// `{ id, kind, item, count }`, its part's path as `id` and the item's
/// [kind](HiddenContent::kind) beside it, so a consumer can group entries
/// without its own table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrippedItem {
    /// The part it was stripped from: a document's own path, or a part within
    /// it (a removed or edited package part, an embedded file).
    pub part: PartId,
    /// The item stripped.
    pub content: HiddenContent,
    /// How many were stripped: elements, parts, blocks, or objects, as the
    /// format counts them.
    pub count: usize,
}

impl Serialize for StrippedItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            id: &'a PartId,
            kind: HiddenContentKind,
            item: HiddenContent,
            count: usize,
        }
        Wire {
            id: &self.part,
            kind: self.content.kind(),
            item: self.content,
            count: self.count,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StrippedItem {
    /// Deserialize from `{ id, kind, item, count }`, refusing a `kind` that is
    /// not the item's.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            id: PartId,
            kind: HiddenContentKind,
            item: HiddenContent,
            count: usize,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.kind != wire.item.kind() {
            return Err(D::Error::custom(format!(
                "stripped item kind `{:?}` is not the kind of `{:?}`",
                wire.kind, wire.item
            )));
        }
        Ok(Self {
            part: wire.id,
            content: wire.item,
            count: wire.count,
        })
    }
}

impl Report {
    /// An empty report on the document whose [source](Document::source) is
    /// `source`, with no parts and a fresh identity, to fill in by hand or by
    /// analysis.
    ///
    /// Fill it with [`insert_part`], or let [`analyze`] produce one.
    ///
    /// [`insert_part`]: Self::insert_part
    /// [`analyze`]: crate::Orchestrator::analyze
    pub fn new(source: AuditHash) -> Self {
        Self {
            id: Uuid::now_v7(),
            source,
            parts: BTreeMap::new(),
            walk: WalkRecord::default(),
            coverage: Coverage::default(),
        }
    }

    /// The [source](Document::source) of the report's document: the digest of
    /// its bytes and decode policy.
    #[must_use]
    pub fn source(&self) -> AuditHash {
        self.source
    }

    /// Whether the report was made from `document` (its source is the
    /// document's), so it can be applied to it. Never for a document not
    /// decoded through a format.
    #[must_use]
    pub fn covers(&self, document: &Document) -> bool {
        document.source() == Some(self.source)
    }

    /// Every part of the report, to read.
    pub fn parts(&self) -> Parts<'_> {
        Parts::new(self)
    }

    /// The policy the document's hidden content was handled under.
    #[must_use]
    pub fn policy(&self) -> HiddenContentPolicy {
        self.walk.policy
    }

    /// The document's format, as its [`FormatId`](elide_codec::FormatId)
    /// names it (`elide.document.docx`); empty for a report built by hand and
    /// not yet applied.
    #[must_use]
    pub fn format(&self) -> &str {
        &self.walk.format
    }

    /// The version of the engine that last walked the document; empty for a
    /// report built by hand and not yet applied.
    #[must_use]
    pub fn engine(&self) -> &str {
        &self.walk.engine
    }

    /// The labels the request put in scope, sorted: its whole vocabulary.
    /// Being listed does not mean anything could find a label; what searched
    /// each modality is [`analyzed`](Self::analyzed). Empty for a report built
    /// by hand.
    #[must_use]
    pub fn in_scope(&self) -> &[LabelRef] {
        &self.coverage.in_scope
    }

    /// Each modality the analysis ran a pipeline over, with the recognizers
    /// and enrichers it ran, sorted by modality. A modality listed with no
    /// recognizer had nothing search it; the parts no pipeline reached are
    /// [`unanalyzed`](Parts::unanalyzed).
    #[must_use]
    pub fn analyzed(&self) -> &[Analyzed] {
        &self.coverage.analyzed
    }

    /// Replace what the last walk saw with `record`.
    pub(crate) fn set_walk(&mut self, record: WalkRecord) {
        self.walk = record;
    }

    /// Replace how far the analysis reached with `coverage`.
    pub(crate) fn set_coverage(&mut self, coverage: Coverage) {
        self.coverage = coverage;
    }

    /// A digest of the report: the version a [`Review`](crate::review::Review) is made
    /// against, and what a [`Schema`](crate::schema::Schema) checks it against when it is read
    /// back.
    ///
    /// Each entity's trail [verifies](elide_core::audit::AuditLog::verify)
    /// on its own, and an entity is refused when it says what its trail does
    /// not, but that cannot catch a report rewritten whole: the trail hashes
    /// are unkeyed, so whoever rewrites an entity can recompute its trail; a
    /// trail cut back to an earlier event is intact in its own right; and a
    /// dropped entity, which would then go unredacted, leaves every remaining
    /// trail intact. The digest covers the report's id, its source,
    /// and every part and every [entity](Entity::digest), so a report read
    /// back against it catches any of these, as long as the digest is kept
    /// where the carrier cannot change it. A [review](crate::review::Review)
    /// that changes the report changes it.
    ///
    /// Parts are ordered by path and entities by id, so the digest does not
    /// depend on the order the report was built or serialized in. A part with
    /// no entities is left out: dropping one hides nothing, and a schema
    /// skips one whose modality it does not know. The
    /// [stripped](Parts::stripped) section is covered after the parts, then
    /// the rest of what the walk saw (the [policy](Self::policy), the
    /// [format](Self::format), the [engine](Self::engine)) and how far the
    /// analysis reached (the labels [in scope](Self::in_scope), what
    /// [analyzed](Self::analyzed) each modality, the parts left
    /// [unanalyzed](Parts::unanalyzed)).
    ///
    /// [`analyze`]: crate::Orchestrator::analyze
    /// [`anonymize_with`]: crate::Orchestrator::anonymize_with
    #[must_use]
    pub fn digest(&self) -> AuditHash {
        digest(self)
    }

    /// The report's identity, a time-ordered UUIDv7 minted when it was
    /// created: what tells two reports with the same findings apart.
    #[must_use]
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The fields the report's digest covers: its id and its source,
    /// then each part with entities, by path, with its modality and its
    /// entities' digests by id, then the stripped section, then what else the
    /// walk saw and the labels searched for.
    pub(crate) fn digest_fields(&self) -> Vec<Vec<u8>> {
        let mut fields = vec![self.id.as_bytes().to_vec(), self.source.as_bytes().to_vec()];
        fields.extend(part_fields(
            self.parts
                .iter()
                .filter(|(_, entities)| !entities.is_empty())
                .map(|(id, entities)| {
                    let digests = entities.digests();
                    let body = digests.iter().map(|d| d.as_bytes().to_vec()).collect();
                    (id, entities.modality_name(), body)
                }),
        ));
        fields.extend(stripped_fields(self.parts().stripped()));
        fields.extend(walk_fields(&self.walk));
        fields.extend(coverage_fields(&self.coverage));
        fields
    }

    /// Set the entities of the part `id` as modality `P`, replacing any.
    ///
    /// For rebuilding a report from out-of-band entities. [`anonymize_with`]
    /// re-decodes the part `id` from the container and applies these through
    /// the `P` pipeline.
    ///
    /// [`anonymize_with`]: crate::Orchestrator::anonymize_with
    pub fn insert_part<P: Modality>(mut self, id: PartId, entities: Vec<Entity<P>>) -> Self
    where
        P::Location: Serialize + DeserializeOwned,
    {
        self.parts.insert(id, Box::new(entities));
        self
    }
}

#[cfg(test)]
mod tests {
    use elide_core::ErrorKind;
    use elide_core::audit::AuditKindTag;
    use elide_core::audit::review::{Manual, ManualIntent};
    use elide_core::entity::LabelRef;
    use elide_core::modality::NoArtifact;
    use elide_core::modality::text::{Text, TextLocation};

    use super::super::test_support::{SOURCE, doc};
    use super::*;
    use crate::schema::Schema;

    #[test]
    fn a_stripped_item_reads_back_only_with_its_own_kind() {
        let item = StrippedItem {
            part: doc(),
            content: HiddenContent::Comment,
            count: 2,
        };
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(
            serde_json::from_value::<StrippedItem>(json.clone()).unwrap(),
            item
        );

        let mut other = json;
        other["kind"] = serde_json::to_value(HiddenContent::Properties.kind()).unwrap();
        assert!(serde_json::from_value::<StrippedItem>(other).is_err());
    }

    /// The digest moves with an entity dropped, and does not move with the
    /// order the entities were built in, or with a part holding none; an
    /// entity changed beside its trail does not read back at all.
    #[test]
    fn the_digest_covers_every_entity() {
        let kept = Entity::fixture("EMAIL_ADDRESS", 0..5);
        let other = Entity::fixture("PERSON_NAME", 6..9);
        let id = Uuid::now_v7();
        let report = |entities: Vec<Entity<Text>>| {
            let mut report = Report::new(SOURCE)
                .insert_part::<Text>(doc(), entities)
                .insert_part::<Text>(doc().child("empty"), Vec::new());
            report.id = id;
            report
        };
        let written = report(vec![kept.clone(), other.clone()]);
        let digest = written.digest();
        assert_eq!(report(vec![other.clone(), kept.clone()]).digest(), digest);

        // A label or location changed beside the trail, on the wire, is
        // refused even by an unchecked read: the entity is its trail.
        let registry = Schema::new().with_modality::<Text>();
        let wire = serde_json::to_value(&written).unwrap();
        let moved_to = serde_json::to_value(TextLocation::inline(0..2)).unwrap();
        for (field, value) in [
            ("label", serde_json::json!("RETAGGED")),
            ("location", moved_to),
        ] {
            let mut tampered = wire.clone();
            for entity in tampered["parts"][0]["entities"].as_array_mut().unwrap() {
                if entity["id"] == serde_json::json!(kept.id()) {
                    entity[field] = value.clone();
                }
            }
            let err = registry
                .read_unchecked::<Report, _>(tampered)
                .map(drop)
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::MalformedInput, "a changed {field}");
        }

        assert_ne!(report(vec![kept.clone()]).digest(), digest);

        let mut without_empty = Report::new(SOURCE).insert_part::<Text>(doc(), vec![kept, other]);
        without_empty.id = id;
        assert_eq!(without_empty.digest(), digest);

        // Another report with the same findings has another identity.
        assert_ne!(
            Report::new(SOURCE)
                .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..5)])
                .digest(),
            Report::new(SOURCE)
                .insert_part::<Text>(doc(), vec![Entity::fixture("EMAIL_ADDRESS", 0..5)])
                .digest(),
        );
    }

    #[test]
    fn a_part_is_read_by_its_id() {
        let entity = Entity::fixture("EMAIL_ADDRESS", 0..4);
        let id = entity.id();
        let part = doc().child("word/media/image1.png");
        let report = Report::new(SOURCE).insert_part::<Text>(part.clone(), vec![entity]);

        let read = report.parts().get::<Text>(&part).unwrap();
        assert_eq!(read.entities().len(), 1);
        assert_eq!(
            *read.entity(id).unwrap().label(),
            LabelRef::new("EMAIL_ADDRESS")
        );
    }

    #[test]
    fn an_unknown_part_or_another_modality_is_not_found() {
        let report =
            Report::new(SOURCE).insert_part::<Text>(doc(), vec![Entity::fixture("X", 0..4)]);
        let missing = report
            .parts()
            .get::<Text>(&PartId::leaf("missing"))
            .unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        struct Other;
        impl Modality for Other {
            type Artifact = NoArtifact;
            type Data = <Text as Modality>::Data;
            type Location = <Text as Modality>::Location;
            type Replacement = <Text as Modality>::Replacement;

            const NAME: &'static str = "other";
        }
        assert_eq!(
            report.parts().get::<Other>(&doc()).unwrap_err().kind(),
            ErrorKind::NotFound,
        );
    }

    #[test]
    fn parts_walk_in_path_order_from_the_document() {
        let b = PartId::leaf("word/embeddings/b.xlsx");
        let a = PartId::leaf("word/embeddings/a.eml");
        let report = Report::new(SOURCE)
            .insert_part::<Text>(b.child("xl/media/image1.png"), Vec::new())
            .insert_part::<Text>(b.clone(), Vec::new())
            .insert_part::<Text>(a.child("part-2.txt"), Vec::new())
            .insert_part::<Text>(PartId::root(), Vec::new())
            .insert_part::<Text>(a.clone(), Vec::new())
            .insert_part::<Text>(a.child("part-1.html"), Vec::new());

        let ids: Vec<&PartId> = report.parts().ids().map(|(id, _)| id).collect();
        let expected = [
            PartId::root(),
            a.clone(),
            a.child("part-1.html"),
            a.child("part-2.txt"),
            b.clone(),
            b.child("xl/media/image1.png"),
        ];
        assert_eq!(ids, expected.iter().collect::<Vec<_>>());
        assert_eq!(report.source(), SOURCE);
    }

    #[test]
    fn an_entity_is_reached_in_a_nested_part_by_id_alone() {
        let entity = Entity::fixture("EMAIL_ADDRESS", 0..4);
        let id = entity.id();
        let nested = PartId::leaf("report.docx").child("word/media/image1.png");
        let report = Report::new(SOURCE).insert_part::<Text>(nested, vec![entity]);

        assert_eq!(
            report
                .parts()
                .entity::<Text>(id)
                .map(|e| e.label().as_str()),
            Some("EMAIL_ADDRESS"),
        );
        assert!(report.parts().entity::<Text>(Uuid::now_v7()).is_none());
    }

    #[test]
    fn entities_are_walked_across_modalities_and_name_their_reviewers() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        struct Other;
        impl Modality for Other {
            type Artifact = NoArtifact;
            type Data = <Text as Modality>::Data;
            type Location = <Text as Modality>::Location;
            type Replacement = <Text as Modality>::Replacement;

            const NAME: &'static str = "other";
        }

        let mut reviewed = Entity::fixture("EMAIL_ADDRESS", 0..4);
        let location = reviewed.location().clone();
        reviewed.record_manual(Manual::new("alice", ManualIntent::Suppress, location));
        let other = Entity::<Other>::fixture_at("PHONE_NUMBER", TextLocation::inline(0..3));
        let report = Report::new(SOURCE)
            .insert_part::<Other>(PartId::leaf("b.txt"), vec![other])
            .insert_part::<Text>(PartId::leaf("a.txt"), vec![reviewed]);

        let read: Vec<_> = report
            .parts()
            .entities()
            .map(|found| {
                let kinds: Vec<AuditKindTag> =
                    found.entity.events().map(|event| event.tag()).collect();
                (
                    found.part.to_string(),
                    found.modality,
                    found.entity.label().as_str().to_owned(),
                    found.entity.is_suppressed(),
                    kinds,
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (
                    "a.txt".to_owned(),
                    "text",
                    "EMAIL_ADDRESS".to_owned(),
                    true,
                    vec![AuditKindTag::Pattern, AuditKindTag::Manual],
                ),
                (
                    "b.txt".to_owned(),
                    "other",
                    "PHONE_NUMBER".to_owned(),
                    false,
                    vec![AuditKindTag::Pattern],
                ),
            ]
        );
        assert_eq!(
            report.parts().reviewers().into_iter().collect::<Vec<_>>(),
            ["alice"]
        );

        let first = report.parts().entities().next().unwrap();
        let events: Vec<_> = first.entity.events().collect();
        assert_eq!(
            events[0].label().map(LabelRef::as_str),
            Some("EMAIL_ADDRESS")
        );
        assert!(events[0].matched_by().is_some());
        assert_eq!(events[1].intent(), Some(&ManualIntent::Suppress));
        assert_eq!(events[1].reviewer(), Some("alice"));
    }
}
