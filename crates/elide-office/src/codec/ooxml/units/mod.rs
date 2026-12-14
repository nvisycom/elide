//! Units of hidden content that go whole when what they say is redacted away.
//!
//! Removing a whole segment removes the unit it stands for. A text replacement
//! alone would empty a comment or a deletion but leave its element, its
//! author, and everything that points at it behind, so an encode cuts each unit
//! its items emptied in the same splice that writes their text, and then
//! removes what references it ([`Removal::edits`]):
//!
//! - a tracked deletion (`w:del`), its author with it: deleted content is not
//!   part of the final document, so nothing a reader sees changes;
//! - a Word comment (`w:comment`), and its range marks and reference in the
//!   stories, with the run holding the reference when it holds nothing else;
//! - a presentation comment (`p:cm`, and a modern `p188:cm` or `p188:reply`);
//! - a workbook comment (`comment`), the threaded comments on its cell, and the
//!   note shape that draws it; and a threaded comment, with its replies, and
//!   when it starts a thread, the workbook comment mirroring it on its cell
//!   with that comment's note shape.
//!
//! A unit is emptied when it holds content (what a comment says, what a
//! deletion removed) and every piece of it is now empty, a unit nested in it
//! included; an author emptied on its own leaves its unit standing. What is a
//! unit is read with the text ([`HoldingElement`]).
//!
//! [`HoldingElement`]: crate::opc::xml::attributes::HoldingElement

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use elide_codec::extract::ExtractedItem;
use elide_core::content::ContentClass;

use super::OoxmlAddress;
use crate::docx::CommentAnchors;
use crate::opc::package::index::Index;
use crate::opc::package::relationships::{COMMENTS, THREADED_COMMENTS, VML_DRAWING};
use crate::opc::sanitize::PartEdits;
use crate::opc::xml::edit::{Action, Attribute, Edit, Name, Rules};
use crate::opc::xml::ns::{THREADED, X};
use crate::opc::{Holds, PartKind, PartPath, Replacement, Unit, UnitKind};
use crate::xlsx::{CellCoord, CommentNotes};

/// The removal of the units an encode's items emptied.
#[derive(Debug, Default)]
pub(super) struct Removal {
    /// A cut of each unit emptied.
    pub(super) cuts: Vec<Replacement>,
    /// The ids of the Word comments removed.
    word_comments: HashSet<String>,
    /// The cells whose workbook comment goes, by the part of the workbook or
    /// threaded comment that said so.
    cells: HashMap<PartPath, HashSet<CellCoord>>,
    /// The ids of the threaded comments removed, by their part.
    threads: HashMap<PartPath, HashSet<String>>,
}

/// The cells whose workbook comment goes, by the sheet they are on.
pub(super) type SheetCells = HashMap<PartPath, HashSet<CellCoord>>;

impl Removal {
    /// The units of `units` (each part's) that `items` emptied.
    pub(super) fn of(
        items: &[ExtractedItem<OoxmlAddress>],
        units: &HashMap<PartPath, Vec<Unit>>,
    ) -> Self {
        // The content of each part's units: each item's span, and whether it
        // is now empty.
        let mut content: HashMap<&PartPath, Vec<(Range<usize>, bool)>> = HashMap::new();
        for item in items {
            if matches!(
                item.address.holds,
                Some(Holds::CommentText | Holds::DeletedText)
            ) {
                content
                    .entry(&item.address.part)
                    .or_default()
                    .push((item.address.span.clone(), item.value.is_empty()));
            }
        }
        let mut removal = Self::default();
        for (path, mut spans) in content {
            let Some(units) = units.get(path) else {
                continue;
            };
            if spans.iter().all(|&(_, empty)| !empty) {
                continue;
            }
            spans.sort_by_key(|(span, _)| span.start);
            for unit in units.iter().filter(|unit| is_emptied(&unit.range, &spans)) {
                removal.unit(path, unit);
            }
        }
        removal
    }

    /// Cut `unit` of the part at `path`, noting what references it.
    fn unit(&mut self, path: &PartPath, unit: &Unit) {
        self.cuts
            .push(Replacement::cut(path.clone(), unit.range.clone()));
        let cell = unit.cell.as_deref().and_then(|cell| cell.parse().ok());
        match unit.kind {
            UnitKind::Alone => {}
            UnitKind::WordComment => self.word_comments.extend(unit.id.clone()),
            UnitKind::SheetComment | UnitKind::ThreadedComment => {
                if unit.kind == UnitKind::ThreadedComment {
                    let threads = self.threads.entry(path.clone()).or_default();
                    threads.extend(unit.id.clone());
                }
                // A reply leaves its thread's mirror.
                if let Some(cell) = cell.filter(|_| !unit.reply) {
                    self.cells.entry(path.clone()).or_default().insert(cell);
                }
            }
        }
    }

    /// Whether nothing references the units removed.
    pub(super) fn references_nothing(&self) -> bool {
        self.word_comments.is_empty() && self.cells.is_empty() && self.threads.is_empty()
    }

    /// The cells whose workbook comment goes, by the sheet of the part that
    /// said so.
    pub(super) fn sheet_cells(&self, index: &Index) -> SheetCells {
        let mut sheets = SheetCells::new();
        for (part, cells) in &self.cells {
            for sheet in index.sources(part) {
                sheets.entry(sheet.clone()).or_default().extend(cells);
            }
        }
        sheets
    }

    /// The edits removing what references the units removed: a Word comment's
    /// anchors in the stories; on each sheet in `sheets`, its cells' workbook
    /// comments, threaded comments, and note shapes; and a threaded comment's
    /// replies.
    pub(super) fn edits<'a>(&'a self, index: &Index, sheets: &'a SheetCells) -> PartEdits<'a> {
        let mut edits = PartEdits::new();
        let mut add = |part: PartPath, edit: Box<dyn Edit + 'a>| {
            edits.entry(part).or_default().push(edit);
        };
        if !self.word_comments.is_empty() {
            for part in &index.parts {
                if matches!(index.kind(&part.path), PartKind::Main | PartKind::Story) {
                    let anchors = CommentAnchors::of(&self.word_comments);
                    add(part.path.clone(), Box::new(anchors));
                }
            }
        }
        let mut threads: HashMap<PartPath, Threads<'a>> = self
            .threads
            .iter()
            .map(|(part, ids)| (part.clone(), Threads::default().replying(ids)))
            .collect();
        for (sheet, cells) in sheets {
            for comments in index.related(sheet, COMMENTS) {
                add(comments, Box::new(SheetComments(cells)));
            }
            for drawing in index.related(sheet, VML_DRAWING) {
                add(drawing, Box::new(CommentNotes::on(cells)));
            }
            for threaded in index.related(sheet, THREADED_COMMENTS) {
                threads.entry(threaded).or_default().cells = Some(cells);
            }
        }
        for (part, threads) in threads {
            add(part, Box::new(threads));
        }
        edits
    }
}

/// Whether the unit spanning `range` holds content among `spans` (sorted by
/// start) and all of it is empty.
fn is_emptied(range: &Range<usize>, spans: &[(Range<usize>, bool)]) -> bool {
    let first = spans.partition_point(|(span, _)| span.start < range.start);
    let mut inside = spans[first..]
        .iter()
        .take_while(|(span, _)| span.end <= range.end)
        .peekable();
    inside.peek().is_some() && inside.all(|&(_, empty)| empty)
}

/// The threaded comments on some cells, and the replies to some threaded
/// comments.
#[derive(Debug, Default)]
struct Threads<'a> {
    cells: Option<&'a HashSet<CellCoord>>,
    parents: Option<&'a HashSet<String>>,
}

impl<'a> Threads<'a> {
    /// These threaded comments, and the replies to `parents`.
    fn replying(mut self, parents: &'a HashSet<String>) -> Self {
        self.parents = Some(parents);
        self
    }
}

impl Rules for Threads<'_> {
    fn content(&self) -> Option<ContentClass> {
        Some(ContentClass::Comment)
    }

    fn element(&self, name: Name<'_>, attributes: &[Attribute<'_>]) -> Action {
        if !name.is(THREADED, "threadedComment") {
            return Action::Keep;
        }
        let on_cell = self.cells.is_some_and(|cells| on(cells, attributes));
        let reply = self.parents.is_some_and(|parents| {
            Attribute::value_of(attributes, "parentId")
                .is_some_and(|parent| parents.contains(parent.as_ref()))
        });
        if on_cell || reply {
            Action::Remove
        } else {
            Action::Keep
        }
    }
}

/// The workbook comments on these cells.
struct SheetComments<'a>(&'a HashSet<CellCoord>);

impl Rules for SheetComments<'_> {
    fn content(&self) -> Option<ContentClass> {
        Some(ContentClass::Comment)
    }

    fn element(&self, name: Name<'_>, attributes: &[Attribute<'_>]) -> Action {
        if name.is(X, "comment") && on(self.0, attributes) {
            Action::Remove
        } else {
            Action::Keep
        }
    }
}

/// Whether the element carrying `attributes` is on one of `cells`, by its
/// `ref`.
fn on(cells: &HashSet<CellCoord>, attributes: &[Attribute<'_>]) -> bool {
    Attribute::value_of(attributes, "ref")
        .and_then(|cell| cell.parse::<CellCoord>().ok())
        .is_some_and(|cell| cells.contains(&cell))
}

#[cfg(test)]
mod tests;
