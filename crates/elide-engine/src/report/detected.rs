//! [`Report`]: the detected-but-not-yet-applied entities of a document.
//!
//! They are reviewed per part before [`anonymize_with`]. Detection (`analyze`)
//! and redaction (`anonymize_with`) are split so a reviewer can inspect the
//! entities in between and say what to change through a [`Review`]: suppress a
//! false positive, include a missed one, relabel or relocate a finding, each
//! recorded on the entity's audit trail. A document's entities span several
//! coordinate systems (its own modality, plus every container part's), so the
//! report keeps them separated: every part's entities are keyed by its
//! [`PartId`] path, each read through a typed accessor. There is no distinct
//! "body", the document's own content is simply the [root] part.
//!
//! The report serializes to a part-list view,
//! `{ "source": "<hex>", parts: [ { "id": ["word/media/image1.png"], .. } ] }`,
//! so an external consumer (a review UI) can identify which part each entity
//! belongs to. The path is a segment array (never string-joined); each entity
//! carries its own id, label, location, and confidence.
//!
//! The type-erased storage ([`EntityGroup`]) lives in `group`, and the serde
//! wire view in [`schema`]. Each entity carries its own tamper-evident audit
//! trail ([`AuditLog`]) natively, so there is no separate document-level audit
//! type.
//!
//! [`AuditLog`]: elide_core::audit::AuditLog
//! [`anonymize_with`]: crate::Orchestrator::anonymize_with
//! [`Review`]: crate::review::Review
//! [root]: PartId::root
//! [`schema`]: crate::schema

use std::collections::BTreeMap;

use elide_codec::Document;
use elide_core::audit::AuditDigest;
use elide_core::content::{ContentKind, HiddenContentPolicy};
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::Modality;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use super::coverage::{Analyzed, Coverage};
use super::group::EntityGroup;
use super::parts::Parts;
use super::walk::WalkRecord;
use crate::PartId;
use crate::schema::digest;

/// The detected entities of one document, reviewed before it is applied.
///
/// Returned by [`analyze`] and consumed by [`anonymize_with`]. It carries its
/// document's [source], so it is applied to that document alone; every part,
/// the document's own content (the [root]) and every container part within it,
/// is keyed by its [`PartId`] path, and read through [`parts`].
///
/// A report changes only through a [`Review`] applied by
/// [`Orchestrator::review`], which checks each edit against the orchestrator's
/// [`ReviewPolicy`] and records it on the entities' own audit trails, so the
/// report carries every decision to [`anonymize_with`] and to whoever audits it
/// after.
///
/// A clone is the same report, id included, so a review made of one applies to
/// either: clone one to see what a review would make of it without applying
/// the review to the original.
///
/// A report is **pure entity data**: it carries no live document state, so it
/// can be built from scratch ([`new`] + [`insert_part`]), serialized to a
/// part-list `{ parts: [..] }` view, stored, and read back against its [digest]
/// with a [`Schema`]. [`anonymize_with`] re-decodes each part from the
/// container it is applied to, so a rebuilt report redacts just as a
/// freshly-analyzed one does.
///
/// [`analyze`]: crate::Orchestrator::analyze
/// [`anonymize_with`]: crate::Orchestrator::anonymize_with
/// [`Orchestrator::review`]: crate::Orchestrator::review
/// [`new`]: Report::new
/// [`insert_part`]: Report::insert_part
/// [source]: Self::source
/// [root]: PartId::root
/// [`parts`]: Self::parts
/// [`Review`]: crate::review::Review
/// [`ReviewPolicy`]: crate::review::ReviewPolicy
/// [digest]: Self::digest
/// [`Schema`]: crate::schema::Schema
#[derive(Clone)]
#[must_use = "a report is the record of what was found and, once applied, of what was redacted"]
pub struct Report {
    /// The report's identity, minted when it is created and kept across reviews
    /// and round trips, so two reports with the same findings (or none) never
    /// share a digest, and a review of one never applies to the other.
    pub(crate) id: Uuid,
    /// Its document's source.
    pub(crate) source: AuditDigest,
    /// Every part, keyed by its [`PartId`] path. The document's own content is
    /// the root; container parts nest below.
    pub(crate) parts: BTreeMap<PartId, ReportPart>,
    /// What the last walk over the document saw: the hidden content stripped,
    /// the policy, the format, and the engine.
    pub(crate) walk: WalkRecord,
    /// How far the analysis reached: the labels in scope, what each modality
    /// was analyzed by, and the parts nothing analyzed. Applying the report
    /// carries it as it was.
    pub(crate) coverage: Coverage,
}

impl Report {
    /// An empty report on the document whose [source] is `source`, with no
    /// parts and a fresh identity, to fill in by hand or by analysis.
    ///
    /// Fill it with [`insert_part`], or let [`analyze`] produce one.
    ///
    /// [`insert_part`]: Self::insert_part
    /// [`analyze`]: crate::Orchestrator::analyze
    /// [source]: Document::source
    pub fn new(source: AuditDigest) -> Self {
        Self {
            id: Uuid::now_v7(),
            source,
            parts: BTreeMap::new(),
            walk: WalkRecord::default(),
            coverage: Coverage::default(),
        }
    }

    /// The [source] of the report's document: the digest of its bytes and
    /// decode policy.
    ///
    /// [source]: Document::source
    #[must_use]
    pub fn source(&self) -> AuditDigest {
        self.source
    }

    /// Whether the report was made from `document` (its source is the
    /// document's), so it can be applied to it.
    #[must_use]
    pub fn covers(&self, document: &Document) -> bool {
        document.source() == self.source
    }

    /// Every part of the report, to read.
    pub fn parts(&self) -> Parts<'_> {
        Parts::new(self)
    }

    /// The policy asked for the document's hidden content. What each format
    /// made of it shows in the [stripped] section, as each kind's reason.
    ///
    /// [stripped]: Parts::stripped
    #[must_use]
    pub fn policy(&self) -> &HiddenContentPolicy {
        &self.walk.policy
    }

    /// The document's format, as its [`FormatId`] names it
    /// (`elide.document.docx`); empty for a report built by hand and not yet
    /// applied.
    ///
    /// [`FormatId`]: elide_codec::FormatId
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

    /// The labels the request put in scope, sorted: its whole vocabulary. Being
    /// listed does not mean anything could find a label; what searched each
    /// modality is [`analyzed`]. Empty for a report built by hand.
    ///
    /// [`analyzed`]: Self::analyzed
    #[must_use]
    pub fn in_scope(&self) -> &[LabelRef] {
        &self.coverage.in_scope
    }

    /// Each modality the analysis ran a pipeline over, with the recognizers and
    /// enrichers it ran, sorted by modality. A modality listed with no
    /// recognizer had nothing search it; the parts no pipeline reached are
    /// [`unanalyzed`].
    ///
    /// [`unanalyzed`]: Parts::unanalyzed
    #[must_use]
    pub fn analyzed(&self) -> &[Analyzed] {
        &self.coverage.analyzed
    }

    /// A digest of the report: the version a [`Review`] is made against, and
    /// what a [`Schema`] checks it against when it is read back.
    ///
    /// Each entity's trail [verifies] on its own, and an entity is refused when
    /// it says what its trail does not, but that cannot catch a report
    /// rewritten whole: the trail hashes are unkeyed, so whoever rewrites an
    /// entity can recompute its trail; a trail cut back to an earlier event is
    /// intact in its own right; and a dropped entity, which would then go
    /// unredacted, leaves every remaining trail intact. The digest covers the
    /// report's id, its source, and every part and every [entity], so a report
    /// read back against it catches any of these, as long as the digest is kept
    /// where the carrier cannot change it. A [review] that changes the report
    /// changes it.
    ///
    /// Parts are ordered by path and entities by id, so the digest does not
    /// depend on the order the report was built or serialized in. A part with
    /// no entities is left out: dropping one hides nothing, and a schema skips
    /// one whose modality it does not know. The [stripped] section is covered
    /// after the parts, then the rest of what the walk saw (the [policy], the
    /// [format], the [engine]) and how far the analysis reached (the labels [in
    /// scope], what [analyzed] each modality, the parts left [unanalyzed]).
    ///
    /// [`analyze`]: crate::Orchestrator::analyze
    /// [`anonymize_with`]: crate::Orchestrator::anonymize_with
    /// [`Review`]: crate::review::Review
    /// [`Schema`]: crate::schema::Schema
    /// [verifies]: elide_core::audit::AuditLog::verify
    /// [entity]: elide_core::audit::AuditHash::digest
    /// [review]: crate::review::Review
    /// [stripped]: Parts::stripped
    /// [policy]: Self::policy
    /// [format]: Self::format
    /// [engine]: Self::engine
    /// [in scope]: Self::in_scope
    /// [analyzed]: Self::analyzed
    /// [unanalyzed]: Parts::unanalyzed
    #[must_use]
    pub fn digest(&self) -> AuditDigest {
        digest(self)
    }

    /// The report's identity, a time-ordered UUIDv7 minted when it was created:
    /// what tells two reports with the same findings apart.
    #[must_use]
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Set the entities of the part `id` as modality `P`, replacing any.
    ///
    /// A part already in the report keeps its kind; a new one is the body.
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
        let kind = self
            .parts
            .get(&id)
            .map_or(ContentKind::Body, |part| part.kind);
        let entities = Box::new(entities);
        self.parts.insert(id, ReportPart { kind, entities });
        self
    }
}

/// One part of a report: what its content is, and its entities.
#[derive(Clone)]
pub(crate) struct ReportPart {
    /// What the part's content is: the body, or hidden content a format kept.
    pub(crate) kind: ContentKind,
    /// Its entities, a `Vec<Entity<M>>` of the part's modality.
    pub(crate) entities: Box<dyn EntityGroup>,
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
    use crate::Orchestrator;
    use crate::review::Review;
    use crate::schema::Schema;

    /// Setting a part's entities again keeps what the part is.
    #[test]
    fn a_part_set_again_keeps_its_kind() {
        let mut report = Report::new(SOURCE).insert_part::<Text>(doc(), Vec::new());
        report.parts.get_mut(&doc()).unwrap().kind = ContentKind::Properties;
        let report = report
            .insert_part::<Text>(doc(), vec![Entity::stub("PERSON_NAME", 0..4)])
            .insert_part::<Text>(doc().child("new"), Vec::new());
        assert_eq!(report.parts[&doc()].kind, ContentKind::Properties);
        assert_eq!(report.parts[&doc()].entities.ids().len(), 1);
        assert_eq!(report.parts[&doc().child("new")].kind, ContentKind::Body);
    }

    /// A review applied to a clone changes the clone alone.
    #[test]
    fn a_clone_is_reviewed_apart_from_its_original() {
        let entity = Entity::stub("EMAIL_ADDRESS", 0..5);
        let id = entity.id();
        let original = Report::new(SOURCE).insert_part::<Text>(doc(), vec![entity]);
        let digest = original.digest();
        let mut copy = original.clone();
        assert_eq!(copy.digest(), digest);

        let mut review = Review::new(&copy);
        review.part::<Text>(&doc()).unwrap().suppress(id);
        Orchestrator::new()
            .review(&mut copy, &review, "reviewer")
            .unwrap();

        assert_eq!(original.digest(), digest);
        assert_ne!(copy.digest(), digest);
        let suppressed = |report: &Report| {
            report
                .parts()
                .entity::<Text>(id)
                .is_some_and(Entity::is_suppressed)
        };
        assert!(suppressed(&copy) && !suppressed(&original));
    }

    /// The digest moves with an entity dropped, and does not move with the
    /// order the entities were built in, or with a part holding none; an entity
    /// changed beside its trail does not read back at all.
    #[test]
    fn the_digest_covers_every_entity() {
        let kept = Entity::stub("EMAIL_ADDRESS", 0..5);
        let other = Entity::stub("PERSON_NAME", 6..9);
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
                .insert_part::<Text>(doc(), vec![Entity::stub("EMAIL_ADDRESS", 0..5)])
                .digest(),
            Report::new(SOURCE)
                .insert_part::<Text>(doc(), vec![Entity::stub("EMAIL_ADDRESS", 0..5)])
                .digest(),
        );
    }

    #[test]
    fn a_part_is_read_by_its_id() {
        let entity = Entity::stub("EMAIL_ADDRESS", 0..4);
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
        let report = Report::new(SOURCE).insert_part::<Text>(doc(), vec![Entity::stub("X", 0..4)]);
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
        let entity = Entity::stub("EMAIL_ADDRESS", 0..4);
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

        let mut reviewed = Entity::stub("EMAIL_ADDRESS", 0..4);
        let location = reviewed.location().clone();
        reviewed.record_manual(Manual::new("alice", ManualIntent::Suppress, location));
        let other = Entity::<Other>::stub_at("PHONE_NUMBER", TextLocation::inline(0..3));
        let report = Report::new(SOURCE)
            .insert_part::<Other>(PartId::leaf("b.txt"), vec![other])
            .insert_part::<Text>(PartId::leaf("a.txt"), vec![reviewed]);

        let read: Vec<_> = report
            .parts()
            .entities()
            .map(|found| {
                let kinds: Vec<AuditKindTag> =
                    found.entity().events().map(|event| event.tag()).collect();
                (
                    found.part().to_string(),
                    found.modality(),
                    found.entity().label().as_str().to_owned(),
                    found.entity().is_suppressed(),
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
        let events: Vec<_> = first.entity().events().collect();
        assert_eq!(
            events[0].label().map(LabelRef::as_str),
            Some("EMAIL_ADDRESS")
        );
        assert!(events[0].matched_by().is_some());
        assert_eq!(events[1].intent(), Some(&ManualIntent::Suppress));
        assert_eq!(events[1].reviewer(), Some("alice"));
    }
}
