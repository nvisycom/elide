//! [`Parts`]: the parts of a [`Report`] or an [`AppliedReport`], to read.
//!
//! [`Report`]: super::Report
//! [`AppliedReport`]: super::AppliedReport

use std::collections::BTreeSet;
use std::fmt;

use elide_core::content::ContentClass;
use elide_core::entity::{Entity, EntityView};
use elide_core::modality::Modality;
use elide_core::{Error, Result};
use uuid::Uuid;

use super::detected::Report;
use super::group::{EntityGroup, ErasedEntity};
use super::part::Part;
use super::walk::{CharsetItem, StrippedItem};
use crate::PartId;

/// Every part of a report, keyed by its [`PartId`], with its entities to read.
///
/// It also reads the hidden content stripped from them, and the parts no
/// pipeline analyzed. Returned by [`Report::parts`] and
/// [`AppliedReport::parts`], so a report is read the same way before it is
/// applied and after. Read a part as modality `M` with [`get`]; the view
/// resolves the part and checks its modality once. To reach an entity when only
/// its [`id`] is known, use [`entity`].
///
/// [`Report::parts`]: super::Report::parts
/// [`AppliedReport::parts`]: super::AppliedReport::parts
/// [`id`]: Entity::id
/// [`get`]: Self::get
/// [`entity`]: Self::entity
#[derive(Clone, Copy)]
pub struct Parts<'r> {
    report: &'r Report,
}

impl<'r> Parts<'r> {
    pub(crate) fn new(report: &'r Report) -> Self {
        Self { report }
    }

    /// The part `id`, as modality `M`.
    ///
    /// # Errors
    ///
    /// [`NotFound`] when the report holds no part `id`, or holds it as another
    /// modality.
    ///
    /// [`NotFound`]: elide_core::ErrorKind::NotFound
    pub fn get<M: Modality>(self, id: &PartId) -> Result<Part<'r, M>> {
        let part = self
            .report
            .parts
            .get(id)
            .ok_or_else(|| Error::not_found(format!("the report holds no part `{id}`")))?;
        Ok(Part::new(
            part.class,
            typed::<M>(id, part.entities.as_ref())?,
        ))
    }

    /// The entity of modality `M` with [`id`] in any part.
    ///
    /// For a caller that holds an entity's id but not the part it lives in.
    /// Parts of another modality are skipped.
    ///
    /// [`id`]: Entity::id
    #[must_use]
    pub fn entity<M: Modality>(self, id: Uuid) -> Option<&'r Entity<M>> {
        self.report
            .parts
            .iter()
            .filter_map(|(part_id, part)| typed::<M>(part_id, part.entities.as_ref()).ok())
            .find_map(|entities| entities.iter().find(|entity| entity.id() == id))
    }

    /// Each part's [`PartId`], paired with its modality's name
    /// ([`Modality::NAME`], the tag the wire form carries), in path order: the
    /// document's own content (the [root]) first, a part before the parts
    /// nested in it, siblings by name.
    ///
    /// [root]: PartId::root
    pub fn ids(self) -> impl Iterator<Item = (&'r PartId, &'static str)> {
        self.report
            .parts
            .iter()
            .map(|(id, part)| (id, part.entities.modality_name()))
    }

    /// Every entity of every part, read without naming its modality: in path
    /// order, each part's in the order the part holds them.
    ///
    /// For what does not depend on the modality (an entity's id, label,
    /// confidence, its trail's kinds and actors), so a reader walks every
    /// modality the report holds, one added later too, without listing them.
    /// Each serializes as the report writes it; to read its location as its
    /// type, go through [`get`].
    ///
    /// [`get`]: Self::get
    pub fn entities(self) -> impl Iterator<Item = PartEntity<'r>> {
        self.report.parts.iter().flat_map(|(part, entry)| {
            let modality = entry.entities.modality_name();
            entry
                .entities
                .entries()
                .map(move |(entity, erased)| PartEntity {
                    part,
                    modality,
                    entity,
                    erased,
                })
        })
    }

    /// The entity with [`id`] in any part, read without naming its modality.
    ///
    /// For a caller that holds only an entity's id. It finds every entity the
    /// report holds, one detection dropped too, whose trail says why. To read
    /// it as its type, go through [`entity`].
    ///
    /// [`id`]: Entity::id
    /// [`entity`]: Self::entity
    #[must_use]
    pub fn find(self, id: Uuid) -> Option<PartEntity<'r>> {
        self.entities().find(|part| part.entity().id() == id)
    }

    /// Every reviewer who included an entity or decided about one, by the id
    /// they gave, each once, sorted by id.
    pub fn reviewers(self) -> BTreeSet<&'r str> {
        let mut reviewers = BTreeSet::new();
        for part in self.entities() {
            reviewers.extend(part.entity().events().filter_map(|event| event.reviewer()));
        }
        reviewers
    }

    /// Everything stripped from the document, by part and class, ordered by
    /// part then class, each with why.
    ///
    /// The section is a record of what a walk over the document saw, never a
    /// decision a reviewer edits. [`analyze`] fills it, so the removals can be
    /// reviewed before anything is redacted, and [`anonymize_with`] replaces it
    /// with what its own walk saw, so an [`AppliedReport`] is the audit of that
    /// run whatever report was passed in. Both are read back with the report,
    /// and its digest covers them, so a review in another process sees what
    /// will be removed as it was recorded.
    ///
    /// [`analyze`]: crate::Orchestrator::analyze
    /// [`anonymize_with`]: crate::Orchestrator::anonymize_with
    /// [`AppliedReport`]: crate::report::AppliedReport
    pub fn stripped(self) -> impl Iterator<Item = StrippedItem> + 'r {
        self.report.walk.stripped.iter()
    }

    /// What was stripped from the part `id` itself.
    pub fn stripped_from(self, id: &PartId) -> impl Iterator<Item = StrippedItem> + use<'r, '_> {
        self.stripped().filter(move |item| &item.part == id)
    }

    /// What the part `id` holds: the body, or hidden content its format kept
    /// (a document's properties, its comments); `None` when the report holds
    /// no part `id`.
    #[must_use]
    pub fn class(self, id: &PartId) -> Option<ContentClass> {
        self.report.parts.get(id).map(|part| part.class)
    }

    /// The charset each text part was read in when it was not UTF-8, with how
    /// it was found, ordered by part.
    ///
    /// Like the [stripped] section, a record of what a walk saw. A charset
    /// [guessed] from the bytes tells a reviewer the text was read on a guess.
    ///
    /// [stripped]: Self::stripped
    /// [guessed]: elide_codec::content::CharsetSource::Guessed
    pub fn charsets(self) -> impl Iterator<Item = CharsetItem> + 'r {
        self.report.walk.charsets.iter()
    }

    /// Each part no registered pipeline analyzed, in path order, with its
    /// modality's [name]: it was passed through as it was, so nothing in it was
    /// detected or redacted.
    ///
    /// Recorded by the analysis, and carried as it was when the report is
    /// applied: an orchestrator analyzing with no pipeline for a modality (no
    /// image pipeline, say) leaves every part of it here, whatever pipelines
    /// apply the report.
    ///
    /// [name]: Modality::NAME
    pub fn unanalyzed(self) -> impl Iterator<Item = (&'r PartId, &'r str)> {
        self.report
            .coverage
            .unanalyzed
            .iter()
            .map(|(part, modality)| (part, modality.as_str()))
    }
}

/// An entity of a report's part, read without naming its modality.
///
/// [`Parts::entities`] and [`Parts::find`] yield it. It reads the part the
/// entity sits in, the entity's modality, and the entity itself. It serializes
/// as `{ id, modality, entity }`: the part's [`PartId`], its modality's name,
/// and the entity as the report writes it, its audit trail included.
/// [`Schema::part_entity_schema`] describes that form.
///
/// [`Schema::part_entity_schema`]: crate::schema::Schema::part_entity_schema
#[derive(Clone, Copy)]
pub struct PartEntity<'r> {
    /// The part it was found in.
    part: &'r PartId,
    /// Its modality's name ([`Modality::NAME`]).
    modality: &'static str,
    /// The entity.
    entity: EntityView<'r>,
    /// The entity, to serialize as the report writes it.
    pub(crate) erased: &'r ErasedEntity<'r>,
}

impl<'r> PartEntity<'r> {
    /// The part the entity sits in.
    #[must_use]
    pub fn part(&self) -> &'r PartId {
        self.part
    }

    /// The entity's modality's name ([`Modality::NAME`]).
    #[must_use]
    pub fn modality(&self) -> &'static str {
        self.modality
    }

    /// The entity, read without naming its modality.
    #[must_use]
    pub fn entity(&self) -> EntityView<'r> {
        self.entity
    }
}

impl fmt::Debug for PartEntity<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PartEntity")
            .field("part", &self.part)
            .field("modality", &self.modality)
            .field("entity", &self.entity)
            .finish_non_exhaustive()
    }
}

/// The entities of `part` (keyed `id`), as modality `M`.
fn typed<'p, M: Modality>(id: &PartId, part: &'p dyn EntityGroup) -> Result<&'p [Entity<M>]> {
    part.as_any()
        .downcast_ref::<Vec<Entity<M>>>()
        .map(Vec::as_slice)
        .ok_or_else(|| Error::not_found(format!("part `{id}` is not {}", M::NAME)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A part's entity can cross threads and be held across an `.await` in a
    /// `Send` future, as its part, modality, and view can on their own.
    #[test]
    fn a_part_entity_is_send_and_sync() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<PartEntity<'_>>();
    }
}
