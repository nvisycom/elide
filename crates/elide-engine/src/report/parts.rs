//! [`Parts`]: the parts of a [`Report`] or an [`AppliedReport`], to read.
//!
//! [`Report`]: super::Report
//! [`AppliedReport`]: super::AppliedReport

use std::collections::{BTreeMap, BTreeSet};

use elide_core::audit::AuditEventView;
use elide_core::entity::{Entity, EntityView};
use elide_core::modality::Modality;
use elide_core::{Error, Result};
use uuid::Uuid;

use super::detected::{StrippedItem, StrippedRecord};
use super::group::EntityGroup;
use super::part::Part;
use crate::PartId;

/// Every part of a report, keyed by its [`PartId`], to read.
///
/// It also reads the hidden content stripped from them. Returned by [`Report::parts`] and [`AppliedReport::parts`], so a report is
/// read the same way before it is applied and after. Read a part as modality
/// `M` with [`get`](Self::get); the view resolves the part and checks its
/// modality once. To reach an entity when only its [`id`] is known, use
/// [`entity`](Self::entity).
///
/// [`Report::parts`]: super::Report::parts
/// [`AppliedReport::parts`]: super::AppliedReport::parts
/// [`id`]: Entity::id
#[derive(Clone, Copy)]
pub struct Parts<'r> {
    parts: &'r BTreeMap<PartId, Box<dyn EntityGroup>>,
    stripped: &'r StrippedRecord,
}

impl<'r> Parts<'r> {
    pub(crate) fn new(
        parts: &'r BTreeMap<PartId, Box<dyn EntityGroup>>,
        stripped: &'r StrippedRecord,
    ) -> Self {
        Self { parts, stripped }
    }

    /// The part `id`, as modality `M`.
    ///
    /// # Errors
    ///
    /// [`NotFound`](elide_core::ErrorKind::NotFound) when the report holds no
    /// part `id`, or holds it as another modality.
    pub fn get<M: Modality>(self, id: &PartId) -> Result<Part<'r, M>> {
        let part = self
            .parts
            .get(id)
            .ok_or_else(|| Error::not_found(format!("the report holds no part `{id}`")))?;
        Ok(Part::new(typed::<M>(id, part.as_ref())?))
    }

    /// The entity of modality `M` with [`id`] in any part.
    ///
    /// For a caller that holds an entity's id but not the part it lives in.
    /// Parts of another modality are skipped.
    ///
    /// [`id`]: Entity::id
    #[must_use]
    pub fn entity<M: Modality>(self, id: Uuid) -> Option<&'r Entity<M>> {
        self.parts
            .iter()
            .filter_map(|(part_id, part)| typed::<M>(part_id, part.as_ref()).ok())
            .find_map(|entities| entities.iter().find(|entity| entity.id() == id))
    }

    /// Each part's [`PartId`], paired with its modality's name
    /// ([`Modality::NAME`], the tag the wire form carries), in path order: a
    /// document before the parts nested in it, siblings by name. Includes
    /// every document's own part as well as any nested container parts.
    pub fn ids(self) -> impl Iterator<Item = (&'r PartId, &'static str)> {
        self.parts
            .iter()
            .map(|(id, part)| (id, part.modality_name()))
    }

    /// The [`PartId`] of each document the report holds, by name: its
    /// top-level parts, whose [`last_segment`] is the document's name.
    ///
    /// [`last_segment`]: PartId::last_segment
    pub fn documents(self) -> impl Iterator<Item = &'r PartId> {
        self.parts.keys().filter(|id| id.depth() == 1)
    }

    /// Every entity of every part, read without naming its modality: in path
    /// order, each part's in the order the part holds them.
    ///
    /// For what does not depend on the modality (an entity's id, label,
    /// confidence, its trail's kinds and actors), so a reader walks every
    /// modality the report holds, one added later too, without listing them.
    /// A location depends on the modality; read it through [`get`](Self::get).
    pub fn entities(self) -> impl Iterator<Item = PartEntity<'r>> {
        self.parts.iter().flat_map(|(part, group)| {
            let modality = group.modality_name();
            group.views().into_iter().map(move |entity| PartEntity {
                part,
                modality,
                entity,
            })
        })
    }

    /// Every reviewer who included an entity or decided about one, by the id
    /// they gave, each once, sorted by id.
    pub fn reviewers(self) -> BTreeSet<&'r str> {
        let mut reviewers = BTreeSet::new();
        for part in self.entities() {
            reviewers.extend(
                part.entity
                    .events()
                    .iter()
                    .filter_map(AuditEventView::reviewer),
            );
        }
        reviewers
    }

    /// Every item of hidden content stripped from the documents, ordered by
    /// part then item.
    ///
    /// The section is a record of what a walk over the documents saw, never a
    /// decision a reviewer edits. [`analyze`] fills it, so the removals can be
    /// reviewed before anything is redacted, and [`anonymize_with`] replaces it
    /// with what its own walk saw, so an [`AppliedReport`] is the audit of that
    /// run whatever report was passed in. Both are read back with the
    /// report, and its digest covers them, so a review in another process
    /// sees what will be removed as it was recorded.
    ///
    /// [`analyze`]: crate::Orchestrator::analyze
    /// [`anonymize_with`]: crate::Orchestrator::anonymize_with
    /// [`AppliedReport`]: crate::report::AppliedReport
    pub fn stripped(self) -> impl Iterator<Item = StrippedItem> + 'r {
        self.stripped
            .iter()
            .map(|(part, content, count)| StrippedItem {
                part: part.clone(),
                content: *content,
                count,
            })
    }

    /// The items of hidden content stripped from the part `id` itself.
    pub fn stripped_from(self, id: &PartId) -> impl Iterator<Item = StrippedItem> + use<'r, '_> {
        self.stripped().filter(move |item| &item.part == id)
    }
}

/// An entity of a report's part, read without naming its modality: by
/// [`Parts::entities`].
#[derive(Debug, Clone)]
pub struct PartEntity<'r> {
    /// The part it was found in.
    pub part: &'r PartId,
    /// Its modality's name ([`Modality::NAME`]).
    pub modality: &'static str,
    /// The entity.
    pub entity: EntityView<'r>,
}

/// The entities of `part` (keyed `id`), as modality `M`.
fn typed<'p, M: Modality>(id: &PartId, part: &'p dyn EntityGroup) -> Result<&'p [Entity<M>]> {
    part.as_any()
        .downcast_ref::<Vec<Entity<M>>>()
        .map(Vec::as_slice)
        .ok_or_else(|| Error::not_found(format!("part `{id}` is not {}", M::NAME)))
}
