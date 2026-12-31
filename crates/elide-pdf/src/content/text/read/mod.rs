//! The content walker: build a page's decoded text and its glyph→bytes
//! [`OffsetMap`].
//!
//! It walks content operators in order, recursing through `Do`-invoked Form
//! XObjects so their text is located too.
//!
//! Walking one glyph at a time is what lets a detected character span map to
//! the exact glyph byte ranges that drew it. The walk replays the PDF text
//! machinery: it tracks the text matrix and the font-size, spacing and scaling
//! parameters, advances the pen by each glyph's width, and reads a word space
//! wherever the next glyph lands further along than its predecessor's advance
//! accounts for (see [`geometry`]). PDFs store no spaces between positioned
//! glyphs, so this is what recovers the logical text a caller runs detection
//! over.

mod geometry;
mod nested;
mod paint;
mod run;
mod stream;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::mem;
use std::rc::Rc;

use elide_core::{Error, Result};
use lopdf::content::Content;
use lopdf::{Document, ObjectId};

use self::geometry::{Baselines, RunStart};
use self::nested::{Cell, Mask, Nested};
use self::paint::Painted;
use self::run::{Pen, TextRun};
use self::stream::{Frame, Graphics, ScopeFont};
use super::{
    ClippingText, FontEntry, LineStart, OffsetMap, OffsetRun, PenStep, StreamTarget, TextBlock,
};
use crate::pdf::reader::{DocumentExt, GlyphRect, MAX_CONTENT_BYTES, PageFrame, Scope, page_frame};
use crate::pdf::{Block, Pdf};

/// Deepest Form-XObject nesting the walker follows, a guard against
/// pathological or cyclic documents (the cycle guard already stops re-entry;
/// this bounds legitimately deep nesting).
pub(super) const MAX_XOBJECT_DEPTH: u8 = 12;

/// Total Form-XObject walks permitted per page. Depth and the cycle guard bound
/// how *deep* and how re-entrant the walk is, but a form reached through many
/// distinct paths is re-walked on each, so a small document can still fan out
/// to an enormous number of decodes. This caps the total; a genuine page draws
/// far fewer forms than this, so it only bites pathological fan-out.
pub(super) const MAX_XOBJECT_WALKS: u32 = 4_096;

/// The most content the forms and patterns one page draws decode to, all told:
/// a form drawn many times is decoded each time, so the walk budget alone would
/// let a few large forms decode without bound.
pub(super) const MAX_WALKED_BYTES: usize = 4 * MAX_CONTENT_BYTES;

/// Build one [`TextBlock`] per page by walking its content in operator order,
/// the same order lopdf's text extraction uses, so a character offset maps to
/// the glyph that drew it. Text drawn through a `Do`-invoked Form XObject is
/// walked in place, so it is located and redactable like page-level text.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if a page's content, resources, or an XObject
/// stream cannot be read; [`ErrorKind::Redaction`] if a page draws text with a
/// font whose encoding cannot be decoded.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
pub(super) fn text_blocks(source: &Pdf) -> Result<Vec<TextBlock>> {
    let doc = source.doc();
    let pages = doc.get_pages();
    let mut out = Vec::with_capacity(pages.len());
    for (&page, &page_id) in &pages {
        out.push(text_block_for_page(
            doc,
            page,
            page_id,
            source.tags().page(page_id),
        )?);
    }
    Ok(out)
}

/// Build the [`TextBlock`] for one page by walking its content (and the Form
/// XObjects it draws) in operator order, so a character offset maps to the
/// glyph that drew it. `tags` is the block of each marked-content sequence the
/// page's content begins, in order, as the document's structure tree places
/// it.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if the page's content, resources, or an
/// XObject stream cannot be read; [`ErrorKind::Redaction`] if the page draws
/// text with a font whose encoding cannot be decoded.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn text_block_for_page(
    doc: &Document,
    page: u32,
    page_id: ObjectId,
    tags: &[Option<Block>],
) -> Result<TextBlock> {
    let content_data = doc.page_content(page_id)?;
    let content = Content::decode(&content_data)
        .map_err(|e| Error::malformed(format!("page {page} content: {e}")))?;

    let mut text = String::new();
    let mut runs: Vec<OffsetRun> = Vec::new();
    let mut next_char = 0usize;
    let mut rects: Vec<GlyphRect> = Vec::new();
    let mut steps: Vec<PenStep> = Vec::new();
    let mut starts: BTreeMap<u64, LineStart> = BTreeMap::new();
    let mut run_starts: Vec<RunStart> = Vec::new();
    let mut baselines = Baselines::default();
    let mut clipping: Vec<ClippingText> = Vec::new();
    let mut lines = 0u64;
    let mut fonts: Vec<FontEntry> = Vec::new();
    let accum = TextAccum {
        text: &mut text,
        runs: &mut runs,
        next_char: &mut next_char,
        rects: &mut rects,
        steps: &mut steps,
        starts: &mut starts,
        run_starts: &mut run_starts,
        baselines: &mut baselines,
        clipping: &mut clipping,
        lines: &mut lines,
        fonts: &mut fonts,
    };
    let mut walk = Walk::new(doc, page, accum, tags);

    let scope = Scope::page(doc, page_id);
    walk.walk_stream(
        &content,
        Frame {
            stream: StreamTarget::PageContent,
            scope: &scope,
            depth: MAX_XOBJECT_DEPTH,
            inherited: None,
        },
    )?;
    walk.walk_selected()?;
    walk.place_tiles()?;
    let unplaced = walk.unplaced;
    let continuing: HashSet<u64> = geometry::continuing(&run_starts).into_iter().collect();
    for line in &continuing {
        if let Some(start) = starts.get_mut(line) {
            start.continues = true;
        }
    }
    let level = geometry::level(&run_starts, &continuing, &baselines);

    // The page's visible rectangle and rotation, for normalizing glyph device
    // boxes to page fractions. A page missing its boxes falls back to a unit
    // frame, leaving geometry unnormalized rather than failing.
    let frame = page_frame(doc, page_id).unwrap_or(PageFrame::UNIT);

    Ok(TextBlock {
        page,
        page_id,
        text,
        offsets: OffsetMap::new(runs),
        rects,
        steps,
        starts,
        level,
        clipping,
        frame,
        fonts,
        unplaced,
    })
}

/// The growing text, glyph map, and font table a walk appends to. Borrowed so a
/// single accumulation spans the page content and every Form XObject it draws.
struct TextAccum<'a> {
    text: &'a mut String,
    runs: &'a mut Vec<OffsetRun>,
    next_char: &'a mut usize,
    rects: &'a mut Vec<GlyphRect>,
    steps: &'a mut Vec<PenStep>,
    starts: &'a mut BTreeMap<u64, LineStart>,
    run_starts: &'a mut Vec<RunStart>,
    baselines: &'a mut Baselines,
    clipping: &'a mut Vec<ClippingText>,
    /// The lines numbered so far, across the page and every form it draws.
    lines: &'a mut u64,
    fonts: &'a mut Vec<FontEntry>,
}

impl TextAccum<'_> {
    /// The number of a new line, unique across the page.
    fn new_line(&mut self) -> u64 {
        *self.lines += 1;
        *self.lines
    }
}

/// The state threaded through a page's content walk, unchanged as it recurses
/// into Form XObjects: the document walked, the accumulating text/glyph/font
/// output, the pen position shared across the page and every form it draws (so
/// a word gap is judged consistently across a `Do` boundary), the XObjects
/// currently on the recursion stack (cycle guard), the 1-based page number for
/// diagnostics, and the remaining total-walk budget.
struct Walk<'a, 'd> {
    doc: &'d Document,
    accum: TextAccum<'a>,
    /// Where the last shown glyph left the pen, in device space, shared across
    /// every stream of the page (`None` before the first glyph).
    pen: Option<Pen>,
    active: BTreeSet<ObjectId>,
    /// The tiling patterns already selected on this page: a pattern's walk does
    /// not depend on where it is selected, so each is walked once.
    patterns: BTreeSet<ObjectId>,
    /// The tiling patterns selected and not yet walked: each is walked once the
    /// page's own text is, so its text never falls inside the page's.
    selected: Vec<Nested<'d>>,
    /// The soft mask groups set and not yet walked, each walked once the page's
    /// own text is.
    masks: Vec<Mask<'d>>,
    /// The regions tiling patterns paint on this page, each with the pattern
    /// whose cell it was painted in, if any.
    painted: Vec<(Option<ObjectId>, Painted)>,
    /// The tiling pattern whose cell is being walked, if any.
    cell: Option<ObjectId>,
    /// The tiling patterns' cells walked, their glyph boxes held back to be
    /// placed on their tiles.
    cells: BTreeMap<ObjectId, Cell<'d>>,
    page: u32,
    /// Form XObject walks still permitted on this page. The stack-based
    /// `active` guard stops re-entry (cycles) but not re-walks: a form reached
    /// through several distinct paths is walked once per path, so a shallow
    /// tree that draws each child many times per level can fan out to a huge
    /// number of stream decodes without ever recursing cyclically. This bounds
    /// the total, independent of nesting depth.
    walks_remaining: u32,
    /// The bytes of form and pattern content the page's walk may still decode.
    decoded_remaining: usize,
    /// Each font held as an object of its own, read once for the page.
    read_fonts: HashMap<ObjectId, Rc<ScopeFont>>,
    /// Whether a glyph was drawn that can't be placed: in a font whose advances
    /// can't be known, or written vertically.
    unplaced: bool,
    /// The block of each marked-content sequence the page's content begins,
    /// in order.
    tags: &'d [Option<Block>],
    /// How many sequences the page's content has begun.
    sequences: usize,
    /// The block of each marked-content sequence open, innermost last: `None`
    /// for one in no block, or begun outside the page's content.
    marked: Vec<Option<Block>>,
}

impl<'a, 'd> Walk<'a, 'd> {
    /// A walk of page `page` of `doc`, appending to `accum`, its content's
    /// marked-content sequences in the blocks `tags` gives, with nothing walked
    /// yet and the page's whole budget left.
    fn new(doc: &'d Document, page: u32, accum: TextAccum<'a>, tags: &'d [Option<Block>]) -> Self {
        Self {
            doc,
            accum,
            pen: None,
            active: BTreeSet::new(),
            patterns: BTreeSet::new(),
            selected: Vec::new(),
            masks: Vec::new(),
            painted: Vec::new(),
            cell: None,
            cells: BTreeMap::new(),
            page,
            walks_remaining: MAX_XOBJECT_WALKS,
            decoded_remaining: MAX_WALKED_BYTES,
            read_fonts: HashMap::new(),
            unplaced: false,
            tags,
            sequences: 0,
            marked: Vec::new(),
        }
    }

    /// Walk the tiling patterns and soft mask groups the page selected, once
    /// its own text is read, each apart, and what they select in turn after
    /// them.
    ///
    /// # Errors
    ///
    /// As [`walk_pattern`] and [`walk_soft_mask`].
    ///
    /// [`walk_pattern`]: Self::walk_pattern
    /// [`walk_soft_mask`]: Self::walk_soft_mask
    fn walk_selected(&mut self) -> Result<()> {
        loop {
            let selected = mem::take(&mut self.selected);
            let masks = mem::take(&mut self.masks);
            if selected.is_empty() && masks.is_empty() {
                return Ok(());
            }
            for pattern in selected {
                self.walk_pattern(pattern)?;
            }
            for mask in masks {
                self.walk_soft_mask(mask)?;
            }
        }
    }
}

#[cfg(test)]
mod tests;
