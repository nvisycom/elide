//! Text redaction that preserves the document: delete the glyphs that drew a
//! detected span.
//!
//! [`delete`] **deletes** the glyphs of detected spans from the content streams
//! (rather than re-encoding a replacement, which corrupts subset/CID fonts),
//! keeping a real selectable text layer with the detected spans gone. The
//! structures that would retain copies of the text (annotations, `/Info`,
//! `/Metadata`) were already removed at decode by [`rebuild`].
//!
//! A detected character span resolves through the page's [`OffsetMap`] to the
//! exact glyph byte ranges to delete, in whichever content stream drew them.
//!
//! A span is removed, its text closing up, or covered in place: its glyphs are
//! deleted all the same, but a `TJ` number of exactly their advance takes their
//! place, so the text after them stays where it was, and a black box is drawn
//! over them wherever they showed.
//!
//! Text closes up along its line of text, not only its string: running text
//! drawn by several text objects or `Td`s moves back by what closed up before
//! it, as a `TJ` number before its first string, up to the first table cell,
//! column or tab stop, or another line. No gap is left that measures a removed
//! value's width, and no cell moves. A removal that leaves a space either side
//! of it takes the one after it too, so one space is left where the value was.
//!
//! Nor does a line's end measure it. A run of text that ends level with the
//! runs of the lines around it, as justified and right-aligned text does,
//! ends where the layout put it: what closes up in it is shared out over the
//! word spaces it has left, each stretched alike by a `TJ` number, so it ends
//! where its last ink did. A run with a dot leader shares it out over the
//! spaces between the leader's glyphs instead, so the leader still reaches
//! its tab stop. Each space then grows by the removal's width over how many
//! are left, which a run with one space left shows whole; one with none left
//! ends short.
//!
//! [`OffsetMap`]: super::OffsetMap
//! [`rebuild`]: crate::sanitize

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::ops::Range;

use elide_core::primitive::Color;
use elide_core::{Error, Result};
use foldhash::fast::RandomState;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat, dictionary};

use super::{
    Address, Detection, GlyphBytes, GlyphSite, LineStart, Mover, OperandAt, PenStep, StreamTarget,
    TextBlock, TextRedaction,
};
use crate::pdf::Edit;
use crate::pdf::reader::{
    DeviceRect, DocumentExt, GlyphRect, ObjectExt, PageGeometry, StreamExt, Vector, parse_content,
};
use crate::pdf::writer::{encoded, scrub};

/// One glyph to delete: its byte range within its string, and how it is covered
/// in place, if it is: the [`Covering`] it is written with, or, as a detection
/// asks for it, the cover's color alone.
#[derive(Debug, Clone, PartialEq)]
struct Cut<C = Covering> {
    bytes: Range<usize>,
    cover: Option<C>,
}

/// How a glyph is covered in place: the `TJ` number that keeps the text after
/// it where it was, and the color of the box over it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Covering {
    number: f64,
    color: Color,
}

/// The glyphs to delete: grouped first by the content stream object they edit
/// (a page's one content stream, or a form's), then by the string operand
/// ([`Address`]) within that stream.
type Deletions = BTreeMap<ObjectId, BTreeMap<Address, Vec<Cut>>>;

/// A map looked up once per glyph of a page, under a fast hasher seeded per
/// process.
type HashMap<K, V> = std::collections::HashMap<K, V, RandomState>;

/// A set looked up once per glyph of a page, under a fast hasher seeded per
/// process.
type HashSet<T> = std::collections::HashSet<T, RandomState>;

/// A glyph in the content stream object it is drawn in, as one form two pages
/// draw is one stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Located {
    stream: ObjectId,
    site: GlyphSite,
}

/// Where a covered run's `TJ` number goes: its offset in the drained string,
/// and the summed advance of the glyphs it stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cover {
    offset: usize,
    number: f64,
}

/// What one string takes back: the `TJ` number that goes before it as the
/// line it starts closes up, if it does, and its covers.
#[derive(Default)]
struct TakenBack {
    lead: Option<f64>,
    covers: Vec<Cover>,
}

/// What each string of one stream takes back, by its address.
type TakesBack = BTreeMap<Address, TakenBack>;

/// A string `Tj`, `'` or `"` showed, split around its covers into the elements
/// of the `TJ` array that shows it instead.
struct ShownString {
    op: usize,
    pieces: Vec<Object>,
}

/// One run of a page's offset map, as covers' boxes are drawn over it.
struct BoxRun {
    chars: Range<usize>,
    kind: RunKind,
}

/// What a run of a page's offset map is to covers' boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunKind {
    /// A word gap no glyph drew.
    Gap,
    /// Glyphs covered in place, under a box of this color.
    Covered(Color),
    /// Glyphs kept or removed.
    Uncovered,
}

/// The `TJ` number that moves the pen as each glyph is drawn, where it is
/// drawn, as [`numbers`] gives them.
type Numbers = BTreeMap<Located, Option<f64>>;

/// The `ET` of each text object a deletion leaves with no clipping glyph, by
/// the content stream it is in, as [`Deleting::emptied_clips`] gives them.
type Emptied = BTreeMap<ObjectId, BTreeSet<usize>>;

/// The `TJ` kerns a deletion zeroed, each by the content stream it is in and
/// its address there.
type Zeroed = BTreeSet<(ObjectId, Address)>;

/// How each line of one page moves as the text before it closes up, by its
/// number, as [`Deleting::line_shifts`] gives them.
type Shifts = BTreeMap<u64, Shift>;

/// How one line moves as the text before it closes up, along the line in its
/// text space.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shift {
    /// How far back its first glyph moves.
    moved: f64,
    /// How far back the `TJ` number before its first glyph moves it: as far
    /// as it moves, less, on a [carried] line, how far the text matrix carries
    /// it back with the text before it.
    ///
    /// [carried]: LineStart::carried
    lead: f64,
}

/// A line that runs on, as [`Deleting::line_shifts`] meets its first glyph.
#[derive(Debug, Clone, Copy)]
struct Entering {
    /// How far the text before it closed up.
    before: f64,
    /// How far the numbers zeroed within its gap moved the pen, after the
    /// last glyph of the line it continues and before its own first: they no
    /// longer do, so they are no part of the gap, and the text before it
    /// closed up by them already.
    unmoving: f64,
    /// How far the text matrix moves it already, as it is [carried].
    ///
    /// [carried]: LineStart::carried
    carried: f64,
    /// Whether the last glyph of the line it continues was removed.
    removed: bool,
}

/// Where a line has left off so far, as [`Deleting::line_shifts`] walks it.
#[derive(Debug, Clone, Copy)]
struct End {
    /// How far it has closed up, along it in its text space.
    closed: f64,
    /// How much of that the numbers zeroed since its last glyph closed.
    trailing: f64,
    /// One unit along it in text space, in device space.
    basis: Vector,
    /// Whether its last glyph so far was removed.
    removed: bool,
}

/// The lines of one page as [`Deleting::line_shifts`] walks them, each closing
/// up as far as the line it continues: where each has left off, and how each
/// moves.
#[derive(Default)]
struct Lines {
    ends: HashMap<u64, End>,
    /// How far the numbers zeroed before its first glyph closed up each line
    /// still to draw one.
    opening: HashMap<u64, f64>,
    shifts: Shifts,
}

impl Lines {
    /// Record a number zeroed on `line`, which moved the pen `closed` along it.
    fn kern(&mut self, line: u64, closed: f64) {
        match self.ends.get_mut(&line) {
            Some(end) => {
                end.closed += closed;
                end.trailing += closed;
            }
            None => *self.opening.entry(line).or_default() += closed,
        }
    }

    /// Start `line`, starting at `start`, as its first glyph is drawn, closed
    /// up by the numbers zeroed before that glyph. A line that continues
    /// another closes up as far as that line has so far, in its own text
    /// space, and is [`Entering`]; one that doesn't closes up no further, a
    /// [carried] one taking the number that holds it in place. A line already
    /// started gives nothing.
    ///
    /// [carried]: LineStart::carried
    fn enter(&mut self, line: u64, start: &LineStart) -> Option<Entering> {
        if self.ends.contains_key(&line) {
            return None;
        }
        let unmoving = self.opening.remove(&line).unwrap_or(0.0);
        let carried = start
            .carried
            .and_then(|line| self.ends.get(&line))
            .map_or(0.0, |end| end.closed);
        let entering = start
            .after
            .filter(|_| start.continues)
            .and_then(|line| self.ends.get(&line))
            .filter(|before| parallel(before.basis, start.basis))
            .map(|before| {
                let ratio = before.basis.length() / start.basis.length();
                Entering {
                    before: before.closed * ratio,
                    unmoving: unmoving + before.trailing * ratio,
                    carried,
                    removed: before.removed,
                }
            });
        if entering.is_none() && carried != 0.0 {
            let shift = Shift {
                moved: 0.0,
                lead: -carried,
            };
            self.shifts.insert(line, shift);
        }
        let end = End {
            closed: entering.map_or(0.0, |at| at.before) + unmoving,
            trailing: 0.0,
            basis: start.basis,
            removed: false,
        };
        self.ends.insert(line, end);
        entering
    }

    /// How far `line` has closed up so far.
    fn closed(&self, line: u64) -> f64 {
        self.ends.get(&line).map_or(0.0, |end| end.closed)
    }

    /// Draw a glyph on `line`, one that closed it up by `closed`, and was
    /// removed if `gone`.
    fn glyph(&mut self, line: u64, closed: f64, gone: bool) {
        if let Some(end) = self.ends.get_mut(&line) {
            end.closed += closed;
            end.trailing = 0.0;
            end.removed = gone;
        }
    }
}

/// A glyph the space before which may stretch: its index among its page's
/// steps, and one unit along its line in text space, in device units.
type Spot = (usize, f64);

/// How far each glyph of one page stretches the space before it, along its
/// line in its text space, by its index among the page's steps.
type Stretches = BTreeMap<usize, f64>;

/// The characters a run of repeated glyphs leads the eye along, as a table of
/// contents' dot leaders do.
pub(super) const LEADERS: &[char] = &['.', '\u{b7}', '\u{2026}', '_', '-', '\u{2022}'];

/// The fewest glyphs repeated in a row that are a leader.
pub(super) const LEADER_GLYPHS: usize = 4;

/// How far short, in device units, a run must end to stretch: less is the
/// rounding of the numbers a deletion writes.
const SHORT: f64 = 1e-3;

/// How one page's text closes up: how each line moves, and how far each glyph
/// within a line stretches the space before it.
#[derive(Default)]
struct Moves {
    shifts: Shifts,
    stretches: Stretches,
}

/// A run of lines along one baseline as [`Deleting::line_shifts`] walks it,
/// each continuing the one before: how far short of where its last ink ended
/// it ends, and where the space before a glyph may stretch.
#[derive(Default)]
struct Run {
    /// How far back its last kept glyph that draws more than a space moved,
    /// in device units.
    moved: f64,
    /// How far on the pen went past where that glyph's ink ends, as drawn
    /// before the deletion, in device units.
    since: f64,
    /// How far short of where its last ink ended it ends, in device units.
    short: f64,
    /// Whether it has kept a glyph that draws more than a space.
    inked: bool,
    /// The kept glyphs that start a word after a space, past its first.
    words: Vec<Spot>,
    /// The kept glyphs of its leaders, past each one's first.
    leaders: Vec<Spot>,
    /// The leader being drawn: the character it repeats, and its glyphs.
    leader: Option<(char, Vec<Option<Spot>>)>,
}

/// A glyph a [`Run`] keeps that draws more than a space.
struct Inked<'a> {
    /// Where it is, if it may take a number.
    spot: Option<Spot>,
    /// What it reads as.
    read: &'a [char],
    /// Whether a space is read before it.
    spaced: bool,
    /// How far past where its ink ends it leaves the pen, in device units:
    /// the spacing `Tc` and `Tw` add.
    spacing: f64,
}

impl Run {
    /// Keep `glyph`, one that moved back by `moved`.
    fn keep(&mut self, glyph: &Inked<'_>, moved: f64) {
        if let Some(spot) = glyph.spot
            && self.inked
            && glyph.spaced
        {
            self.words.push(spot);
        }
        match (glyph.read, &mut self.leader) {
            ([c], Some((repeated, glyphs))) if c == repeated => glyphs.push(glyph.spot),
            ([c], _) if LEADERS.contains(c) => {
                self.end_leader();
                self.leader = Some((*c, vec![glyph.spot]));
            }
            _ => self.end_leader(),
        }
        self.moved = moved;
        self.since = glyph.spacing;
        self.short = moved;
        self.inked = true;
    }

    /// Pass a move of the pen `advance` long that keeps no ink: a space, a
    /// kern, or a removed glyph that draws more than a space, spaced past
    /// where its ink ends by `spacing`.
    fn pass(&mut self, advance: f64, spacing: Option<f64>) {
        self.since += advance;
        if let Some(spacing) = spacing {
            self.end_leader();
            if self.inked {
                self.short = self.moved + self.since - spacing;
            }
        }
    }

    /// End the leader being drawn: its glyphs past the first may stretch the
    /// space before them, if it is one, and each may take a number.
    fn end_leader(&mut self) {
        if let Some((_, glyphs)) = self.leader.take()
            && glyphs.len() >= LEADER_GLYPHS
            && let Some(spots) = glyphs[1..].iter().copied().collect::<Option<Vec<_>>>()
        {
            self.leaders.extend(spots);
        }
    }

    /// Where its spaces stretch as it ends short: between its leaders'
    /// glyphs, if it has a leader, or, if it ends `level` with the runs near
    /// it, between its words.
    fn spots(&self, level: bool) -> &[Spot] {
        if !self.leaders.is_empty() {
            &self.leaders
        } else if level {
            &self.words
        } else {
            &[]
        }
    }
}

/// How far the spaces of `block` stretch, each run of `runs` that ends short
/// [stretching] the spaces it may by an equal share of how far short it ends,
/// so it ends where its last ink did: a leader still reaches the tab stop it
/// led to, and a justified line the margin.
///
/// [stretching]: Run::spots
fn stretched(block: &TextBlock, runs: BTreeMap<u64, Run>) -> Stretches {
    let mut stretches = Stretches::new();
    for (root, run) in runs {
        let spots = run.spots(block.level.contains(&root));
        if spots.is_empty() || run.short <= SHORT {
            continue;
        }
        let share = run.short / spots.len() as f64;
        for &(index, unit) in spots {
            stretches.insert(index, share / unit);
        }
    }
    stretches
}

/// The `TJ` numbers that stretch a space within a line, by the stream and
/// string they go in, as [`Deleting::stretching`] gives them.
type Stretching = BTreeMap<ObjectId, BTreeMap<Address, Vec<Cover>>>;

/// The lines of each page, by its number, whose gap before them a removal
/// takes with it, as [`swallowed`] finds them.
type Swallowed = BTreeMap<u32, BTreeSet<u64>>;

/// What the `TJ` arrays of one stream keep of the space beside a removal, by
/// where each is, as [`Deleting::spacing`] gives it.
type Spacing = BTreeMap<(StreamTarget, OperandAt), Kept>;

/// The `TJ` number, in thousandths of the font size, at or beyond which one
/// moves the pen on by a word space: as far as the text's reading takes a
/// space to be.
const WORD_GAP: f64 = -200.0;

/// How far apart, in thousandths of the font size, the `TJ` numbers two
/// drawings of one string take before it may be and still be one number, and
/// how near 0 one may be and be none: the gaps they close are measured on the
/// page, so drawings scaled apart differ in the last bits.
const LEAD_TOLERANCE: f64 = 1e-6;

/// How a deletion closed text up: the kerns it zeroed, and each page's
/// [`Moves`], in the order of its blocks.
struct Closing {
    zeroed: Zeroed,
    moves: Vec<Moves>,
}

/// Glyph codes, keyed by the object id of the `/ToUnicode` CMap that maps them.
type Codes = BTreeMap<ObjectId, BTreeSet<Vec<u8>>>;

/// A glyph's code, as collected before it joins its [`Codes`]: the `/ToUnicode`
/// CMap that maps it, its length in bytes, and its value.
type Code = (ObjectId, usize, u32);

/// Redact `detections` in `edit` by deleting the glyphs that drew them, located
/// through `blocks`, the walk of the pristine document `source` that the
/// detections index.
///
/// The output keeps a selectable text layer: only the detected glyphs are
/// removed, with the original fonts and remaining text intact. Because it
/// deletes rather than re-encodes, it does not corrupt subset/CID fonts.
///
/// Every deletion is gathered before any stream is written: a form several
/// pages draw is one stream, and each stream is written once, from its pristine
/// bytes, with every page's deletions in it. A page's content is its one
/// content stream, as the rebuild writes it.
///
/// # Errors
///
/// - [`ErrorKind::MalformedInput`] if the document cannot be read or re-saved;
/// - [`ErrorKind::Redaction`] if a detected glyph cannot be found in its
///   content stream, a stream changed since `source`, or a page's content is
///   not one stream: redaction is refused rather than silently leaving that
///   text in place.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
pub(super) fn delete(redaction: &TextRedaction<'_>, edit: &mut Edit) -> Result<()> {
    let pristine = redaction.source.doc();
    let (to_delete, swallowed) = deletions(pristine, redaction.blocks, redaction.detections)?;
    let deleting = Deleting {
        pristine,
        blocks: redaction.blocks,
        deleted: located_set(&to_delete, |_| true),
        removed: located_set(&to_delete, |cut| cut.cover.is_none()),
        to_delete,
        swallowed,
    };
    let (deleted, surviving) = deleting.codes()?;
    let doc = edit.doc_mut();
    let emptied = deleting.emptied_clips()?;
    let closing = deleting.rewrite(doc, &emptied)?;
    deleting.draw_covers(doc, &closing)?;
    // The deleted codes are scrubbed from each font's `/ToUnicode` CMap,
    // sparing any code surviving text still draws, so the removed text can't
    // be recovered through the code-to-Unicode table.
    scrub(doc, &deleted, &surviving)
}

/// One deletion of text from a document: what it was read from, the blocks
/// read, and the glyphs it deletes.
struct Deleting<'a> {
    pristine: &'a Document,
    blocks: &'a [TextBlock],
    to_delete: Deletions,
    /// Every glyph `to_delete` cuts, looked up once per glyph of each page.
    deleted: HashSet<Located>,
    /// Every glyph `to_delete` removes outright, its text closing up.
    removed: HashSet<Located>,
    /// The lines whose gap before them a removal takes with it, by page.
    swallowed: Swallowed,
}

impl Deleting<'_> {
    /// The codes each font's glyphs in `blocks` draw, split into those
    /// `to_delete` deletes and those surviving text still draws. A code is
    /// scrubbed only if no surviving glyph anywhere uses it, as fonts and their
    /// CMaps are shared and the same code recurs in text that stays; a font
    /// without a `/ToUnicode` contributes nothing, having no code-to-Unicode
    /// table to leak. A glyph is deleted whole, wherever it is drawn: one
    /// drawing a ligature some of whose characters are detected is gone, and so
    /// is one in a form another page's detection deletes from, so its code
    /// survives in no text.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`] and [`glyph_code`].
    fn codes(&self) -> Result<(Codes, Codes)> {
        // Collected unordered, as every glyph of every page is seen and most
        // codes recur, then ordered once.
        let mut deleted_codes = HashSet::<Code>::default();
        let mut surviving_codes = HashSet::<Code>::default();
        for block in self.blocks {
            let mut stream = Streams::new(self.pristine, block.page_id);
            for glyph in block
                .offsets
                .runs()
                .iter()
                .filter_map(|run| run.source.as_ref())
            {
                let codes = if self.deleted.contains(&stream.locate(glyph)?) {
                    &mut deleted_codes
                } else {
                    &mut surviving_codes
                };
                if let Some(code) = glyph_code(block, glyph)? {
                    codes.insert(code);
                }
            }
        }
        Ok((ordered(deleted_codes), ordered(surviving_codes)))
    }

    /// The `ET` of each text object of `blocks`, read from `pristine`, whose
    /// every glyph shown in a clipping render mode `to_delete` deletes, by the
    /// stream it is in: its clip, once the union of those glyphs' outlines, is
    /// left with none, which a viewer may read as no clip at all.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`].
    fn emptied_clips(&self) -> Result<Emptied> {
        let mut emptied = Emptied::new();
        for block in self.blocks {
            let mut stream = Streams::new(self.pristine, block.page_id);
            for text in &block.clipping {
                let mut all = true;
                for glyph in &text.glyphs {
                    if !self.deleted.contains(&stream.locate(glyph)?) {
                        all = false;
                        break;
                    }
                }
                if all {
                    emptied
                        .entry(stream.target(text.stream)?)
                        .or_default()
                        .insert(text.end);
                }
            }
        }
        Ok(emptied)
    }

    /// Write each stream of `to_delete` in `doc` once, from its `pristine`
    /// bytes, with every deletion in it, an empty clip after each `ET`
    /// `emptied` names, and the [`leads`] that close up the lines after it, and
    /// return how it closed text up. A stream a lead goes in is written though
    /// nothing is deleted from it.
    ///
    /// # Errors
    ///
    /// As [`pristine_content`], [`apply_deletions`], [`line_shifts`],
    /// [`leads`] and [`put_covers`], and [`ErrorKind::MalformedInput`] if a
    /// stream can't be encoded.
    ///
    /// [`leads`]: Self::leads
    /// [`line_shifts`]: Self::line_shifts
    /// [`pristine_content`]: Self::pristine_content
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn rewrite(&self, doc: &mut Document, emptied: &Emptied) -> Result<Closing> {
        let mut zeroed = Zeroed::new();
        // Each stream drained, with the covers its strings take back, held
        // until every kern zeroed is known: the lines after them close up by
        // those too.
        let mut drained = BTreeMap::new();
        let mut spacing = self.spacing()?;
        for (id, sites) in &self.to_delete {
            let mut content = self.pristine_content(doc, *id)?;
            let spacing = spacing.remove(id).unwrap_or_default();
            let (kerns, covers) = apply_deletions(&mut content, sites, &spacing)?;
            zeroed.extend(kerns.into_iter().map(|address| (*id, address)));
            drained.insert(*id, (content, covers));
        }
        let moves = self
            .blocks
            .iter()
            .map(|block| self.moves(block, &zeroed))
            .collect::<Result<Vec<_>>>()?;
        let mut leads = self.leads(&moves)?;
        let stretching = self.stretching(&moves)?;
        for id in leads.keys().chain(stretching.keys()) {
            if !drained.contains_key(id) {
                drained.insert(*id, (self.pristine_content(doc, *id)?, TakesBack::new()));
            }
        }
        for (id, strings) in stretching {
            let (_, taken) = drained
                .get_mut(&id)
                .expect("every stream stretched is drained");
            for (address, stretches) in strings {
                let covers = &mut taken.entry(address).or_default().covers;
                covers.extend(stretches);
                covers.sort_by_key(|cover| cover.offset);
            }
        }
        let none = BTreeSet::new();
        for (id, (mut content, covers)) in drained {
            let leads = leads.remove(&id).unwrap_or_default();
            put_covers(
                &mut content,
                covers,
                leads,
                emptied.get(&id).unwrap_or(&none),
            )?;
            doc.set_stream_content(id, encoded(&content)?)?;
        }
        Ok(Closing { zeroed, moves })
    }

    /// What the `TJ` arrays of `blocks` keep of the space beside a removal, by
    /// the stream they are in: the arrays whose first glyph follows a removed
    /// glyph along its line, and the numbers between a kept space glyph and a
    /// removed one in an array. One a form draws counts if any drawing of it
    /// does.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`].
    fn spacing(&self) -> Result<BTreeMap<ObjectId, Spacing>> {
        let mut spacing: BTreeMap<ObjectId, Spacing> = BTreeMap::new();
        for block in self.blocks {
            let mut stream = Streams::new(self.pristine, block.page_id);
            let text: Vec<char> = block.text.chars().collect();
            // The array each line's last glyph so far is in, whether it was
            // removed, and whether it is a space.
            let mut last: HashMap<u64, ((StreamTarget, OperandAt), bool, bool)> =
                HashMap::default();
            // The numbers each line drew since its last glyph.
            let mut numbers: HashMap<u64, Vec<Address>> = HashMap::default();
            for step in &block.steps {
                let (glyph, chars) = match &step.mover {
                    Mover::Glyph { glyph, chars, .. } => (glyph, chars),
                    Mover::Kern(address) => {
                        numbers.entry(step.line).or_default().push(*address);
                        continue;
                    }
                };
                let array = (glyph.address.stream, glyph.address.at);
                let removed = self.removed.contains(&stream.locate(glyph)?);
                let space = !chars.is_empty()
                    && text
                        .get(chars.clone())
                        .is_some_and(|chars| chars.iter().all(|c| c.is_whitespace()));
                let between = numbers.remove(&step.line).unwrap_or_default();
                // The glyph before it along its line: the line's last, or
                // that of the line it continues.
                let before = last.get(&step.line).copied().or_else(|| {
                    let start = block.starts.get(&step.line)?;
                    last.get(&start.after.filter(|_| start.continues)?).copied()
                });
                let after_removal = matches!(before, Some((previous, true, _))
                    if previous != array && glyph.address.item.is_some());
                let stretched = matches!(before, Some((previous, false, true))
                    if previous == array && removed);
                if after_removal || stretched {
                    let kept = spacing
                        .entry(stream.of(glyph)?)
                        .or_default()
                        .entry(array)
                        .or_default();
                    kept.after_removal |= after_removal;
                    if stretched {
                        kept.stretching
                            .extend(between.iter().filter_map(|address| address.item));
                    }
                }
                last.insert(step.line, (array, removed, space));
            }
        }
        Ok(spacing)
    }

    /// The content of the stream `id`, read from its `pristine` bytes.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Redaction`] for a stream `doc` changed since it was read,
    /// and [`ErrorKind::MalformedInput`] if it can't be decoded.
    ///
    /// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn pristine_content(&self, doc: &Document, id: ObjectId) -> Result<Content> {
        let bytes = stream_content(self.pristine, id)?;
        // The edit starts as a copy, so a stream nothing has written is the
        // same object in both, and is not decoded a second time.
        let unchanged = self.pristine.get_object(id).ok() == doc.get_object(id).ok()
            || stream_content(doc, id)? == bytes;
        if !unchanged {
            return Err(Error::redaction(format!(
                "content stream {id:?} changed after its text was read, so its glyphs \
                 cannot be located"
            )));
        }
        parse_content(&bytes)
    }

    /// How `block`'s text closes up, as [`line_shifts`] gives it, each run
    /// that ends short of where a layout put it [stretched] to end there
    /// again.
    ///
    /// # Errors
    ///
    /// As [`line_shifts`].
    ///
    /// [`line_shifts`]: Self::line_shifts
    fn moves(&self, block: &TextBlock, zeroed: &Zeroed) -> Result<Moves> {
        let (moves, runs) = self.line_shifts(block, zeroed, &Stretches::new())?;
        let stretches = stretched(block, runs);
        if stretches.is_empty() {
            return Ok(moves);
        }
        let (moves, _) = self.line_shifts(block, zeroed, &stretches)?;
        Ok(moves)
    }

    /// How far back each line of `block` moves, along the line in text space,
    /// as the text before it closes up: each glyph removed and each kern
    /// `zeroed` on the lines it continues, and the gap before each such line
    /// that a removal takes with it, holds within it, or abuts with less than
    /// a space between them, by its number, less how far `stretches` stretch
    /// the spaces before it. Each line takes up where the line it [continues]
    /// left off, whatever was drawn in between; one that doesn't continue a
    /// line, or runs another way, starts a run of its own, and moves nothing;
    /// nor does one with nothing closed before it. A [carried] line, which the
    /// text matrix moves as far as the line it carries on from closed up,
    /// takes a number for the rest, or one that holds it in place.
    ///
    /// What has closed up is carried along the line in the text space of the
    /// line it is on, so a run of lines drawn alike, as a form drawn twice
    /// draws them, closes up by exactly the same numbers each time, however
    /// each drawing is scaled. A stretch before a line's first glyph moves the
    /// line; one within a line is a number of the [`Moves`] given. Each run of
    /// lines, by the line that starts it, comes with how far short it ends
    /// and where its spaces may stretch.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`].
    ///
    /// [carried]: LineStart::carried
    /// [continues]: LineStart::continues
    fn line_shifts(
        &self,
        block: &TextBlock,
        zeroed: &Zeroed,
        stretches: &Stretches,
    ) -> Result<(Moves, BTreeMap<u64, Run>)> {
        let mut stream = Streams::new(self.pristine, block.page_id);
        let none = BTreeSet::new();
        let swallowed = self.swallowed.get(&block.page).unwrap_or(&none);
        let text: Vec<char> = block.text.chars().collect();
        let mut lines = Lines::default();
        let mut moves = Moves::default();
        // The line that starts the run each line is in, and each run.
        let mut roots: HashMap<u64, u64> = HashMap::default();
        let mut runs: BTreeMap<u64, Run> = BTreeMap::new();
        for (index, step) in block.steps.iter().enumerate() {
            // A line that draws no glyph places nothing.
            let Some(start) = block.starts.get(&step.line) else {
                continue;
            };
            let unit = start.basis.length();
            let (gone, drawn, width) = match &step.mover {
                Mover::Glyph {
                    glyph,
                    chars,
                    width,
                    ..
                } => (self.removed.contains(&stream.locate(glyph)?), chars, *width),
                Mover::Kern(address) => {
                    if zeroed.contains(&(stream.target(address.stream)?, *address)) {
                        lines.kern(step.line, step.advance);
                    }
                    if let Some(run) = roots.get(&step.line).and_then(|root| runs.get_mut(root)) {
                        run.since += step.advance * unit;
                    }
                    continue;
                }
            };
            let stretch = stretches.get(&index).copied().unwrap_or(0.0);
            let new = !lines.ends.contains_key(&step.line);
            let mut closed = if gone { step.advance } else { 0.0 };
            let entering = lines.enter(step.line, start);
            if let Some(at) = entering {
                // The gap before the line goes where a removal takes the space
                // after it, where it lies within a removal, and where it is
                // less than a space beside one, as a kern is.
                let taken = swallowed.contains(&step.line)
                    || (gone && at.removed)
                    || ((gone || at.removed) && start.touches);
                let gap = if taken {
                    start.gap - at.unmoving
                } else {
                    -at.unmoving
                } - stretch;
                let moved = at.before + gap;
                let lead = moved - at.carried;
                if moved != 0.0 || lead != 0.0 {
                    lines.shifts.insert(step.line, Shift { moved, lead });
                }
                closed += gap;
            } else if !new && stretch != 0.0 {
                closed -= stretch;
                moves.stretches.insert(index, stretch);
            }
            lines.glyph(step.line, closed, gone);
            if new {
                let root = start
                    .after
                    .filter(|_| entering.is_some())
                    .and_then(|after| roots.get(&after).copied())
                    .unwrap_or(step.line);
                roots.insert(step.line, root);
            }
            let run = runs.entry(roots[&step.line]).or_default();
            if entering.is_some() {
                run.since += start.gap * unit;
            }
            let read = text.get(drawn.clone()).unwrap_or_default();
            let spacing = (step.advance - width) * unit;
            if read.iter().all(|c| c.is_whitespace()) {
                run.pass(step.advance * unit, None);
            } else if gone {
                run.pass(step.advance * unit, Some(spacing));
            } else {
                let inked = Inked {
                    // A glyph drawn at font size 0 takes no number.
                    spot: (step.scale != 0.0 && unit > 0.0).then_some((index, unit)),
                    read,
                    spaced: drawn
                        .start
                        .checked_sub(1)
                        .and_then(|at| text.get(at))
                        .is_some_and(|c| c.is_whitespace()),
                    spacing,
                };
                run.keep(&inked, lines.closed(step.line) * unit);
            }
        }
        for run in runs.values_mut() {
            run.end_leader();
        }
        moves.shifts = lines.shifts;
        Ok((moves, runs))
    }

    /// The `TJ` number each string that starts a line takes before it, as the
    /// line moves back by its page's [`Moves`], by the stream it is in: a
    /// positive number moves the pen back, by `n / 1000 × Tfs × Th`. A string
    /// starts a line where its glyph is the line's first.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Redaction`] for a line that moves back but is drawn at font
    /// size 0, where no number moves it, or for a string that starts lines
    /// moving back differently, as a form drawn twice might: a number is
    /// written once into its stream, so it must move every drawing of it. And
    /// as [`Streams::of`].
    ///
    /// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
    fn leads(&self, moves: &[Moves]) -> Result<BTreeMap<ObjectId, BTreeMap<Address, f64>>> {
        let mut leads: BTreeMap<ObjectId, BTreeMap<Address, f64>> = BTreeMap::new();
        for (block, moves) in self.blocks.iter().zip(moves) {
            let mut stream = Streams::new(self.pristine, block.page_id);
            // A line drawn on after text elsewhere is not started again.
            let mut started = HashSet::<u64>::default();
            for step in &block.steps {
                let Mover::Glyph { glyph, .. } = &step.mover else {
                    continue;
                };
                if !started.insert(step.line) {
                    continue;
                }
                let number = match moves.shifts.get(&step.line).map(|shift| shift.lead) {
                    Some(lead) if lead != 0.0 => {
                        let scale = block.starts.get(&step.line).map_or(0.0, |s| s.scale);
                        if scale == 0.0 {
                            return Err(Error::redaction(format!(
                                "the text at operation {} of {:?} closes up but is drawn at \
                                 font size 0, where no `TJ` number moves it",
                                glyph.address.at.op, glyph.address.stream
                            )));
                        }
                        lead * 1000.0 / scale
                    }
                    _ => 0.0,
                };
                let at = leads.entry(stream.of(glyph)?).or_default();
                match at.get(&glyph.address) {
                    Some(&drawn) if (drawn - number).abs() > LEAD_TOLERANCE => {
                        return Err(Error::redaction(format!(
                            "the text at operation {} of {:?} is drawn more than once, \
                             closing up differently, so it can't close up",
                            glyph.address.at.op, glyph.address.stream
                        )));
                    }
                    _ => {
                        at.insert(glyph.address, number);
                    }
                }
            }
        }
        for at in leads.values_mut() {
            at.retain(|_, number| number.abs() > LEAD_TOLERANCE);
        }
        leads.retain(|_, at| !at.is_empty());
        Ok(leads)
    }

    /// The `TJ` numbers that stretch the space before a glyph within a line,
    /// as each page's [`Moves`] stretch it, by the stream and string the glyph
    /// is in: each in thousandths of the font size, negative to move the pen
    /// on, at the glyph's offset in its string once the cuts before it are
    /// drained.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Redaction`] for a glyph drawn more than once, stretching
    /// differently, as a form drawn twice might: a number is written once
    /// into its stream, so it must move every drawing of it. Likewise for a
    /// number another drawing of its string, in a font of its own, would
    /// write inside a glyph. And as [`Streams::of`].
    ///
    /// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
    fn stretching(&self, moves: &[Moves]) -> Result<Stretching> {
        let differently = |glyph: &GlyphBytes| {
            Error::redaction(format!(
                "the text at operation {} of {:?} is drawn more than once, \
                 stretching differently, so it can't close up",
                glyph.address.at.op, glyph.address.stream
            ))
        };
        // Each number by where its glyph's code starts in the string.
        let mut numbers: BTreeMap<(ObjectId, Address), BTreeMap<usize, f64>> = BTreeMap::new();
        for (block, moves) in self.blocks.iter().zip(moves) {
            let mut stream = Streams::new(self.pristine, block.page_id);
            for (&index, &stretch) in &moves.stretches {
                let Some(PenStep {
                    mover: Mover::Glyph { glyph, .. },
                    scale,
                    ..
                }) = block.steps.get(index)
                else {
                    continue;
                };
                let number = -stretch * 1000.0 / scale;
                let at = numbers
                    .entry((stream.of(glyph)?, glyph.address))
                    .or_default();
                match at.get(&glyph.bytes.start) {
                    Some(&drawn) if (drawn - number).abs() > LEAD_TOLERANCE => {
                        return Err(differently(glyph));
                    }
                    _ => {
                        at.insert(glyph.bytes.start, number);
                    }
                }
            }
        }
        // A drawing that doesn't stretch a glyph another does would be
        // stretched by its number too, and one that decodes the string's bytes
        // as other glyphs would have a glyph split by it.
        if !numbers.is_empty() {
            for (block, moves) in self.blocks.iter().zip(moves) {
                let mut stream = Streams::new(self.pristine, block.page_id);
                for (index, step) in block.steps.iter().enumerate() {
                    let Mover::Glyph { glyph, .. } = &step.mover else {
                        continue;
                    };
                    let Some(at) = numbers.get(&(stream.of(glyph)?, glyph.address)) else {
                        continue;
                    };
                    let drawn = &glyph.bytes;
                    if at.range(drawn.start + 1..drawn.end).next().is_some() {
                        return Err(Error::redaction(format!(
                            "page {} decodes the glyphs at operation {} of {:?} unlike \
                             another drawing of them, so they can't close up",
                            block.page, glyph.address.at.op, glyph.address.stream
                        )));
                    }
                    let unstretched = !moves.stretches.contains_key(&index)
                        && at
                            .get(&drawn.start)
                            .is_some_and(|number| number.abs() > LEAD_TOLERANCE);
                    if unstretched {
                        return Err(differently(glyph));
                    }
                }
            }
        }
        let mut stretching = Stretching::new();
        for ((id, address), numbers) in numbers {
            let cuts = self
                .to_delete
                .get(&id)
                .and_then(|sites| sites.get(&address))
                .map_or(&[][..], Vec::as_slice);
            let covers = numbers.into_iter().map(|(start, number)| {
                let drained: usize = cuts
                    .iter()
                    .filter(|cut| cut.bytes.end <= start)
                    .map(|cut| cut.bytes.len())
                    .sum();
                Cover {
                    offset: start - drained,
                    number,
                }
            });
            stretching
                .entry(id)
                .or_default()
                .insert(address, covers.collect());
        }
        Ok(stretching)
    }

    /// Draw a box of its color over the covered glyphs of `to_delete` on every
    /// page of `blocks` that shows them, a form's on each page drawing it: a
    /// box per line, over their glyph boxes joined across the word gaps between
    /// them, drawn after the page's content at its initial graphics state. A
    /// glyph a clip hides has no box, so draws none. Each box is drawn where
    /// its glyphs are once the removals and `zeroed` kerns before them on their
    /// line have closed up.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`], [`content_stream`] and [`Deleting::moved_rects`],
    /// and [`ErrorKind::MalformedInput`] if a page's content can't be read or
    /// the boxes encoded.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn draw_covers(&self, doc: &mut Document, closing: &Closing) -> Result<()> {
        let covered = located(&self.to_delete, |cut| cut.cover.map(|cover| cover.color));
        if covered.is_empty() {
            return Ok(());
        }
        for (block, moves) in self.blocks.iter().zip(&closing.moves) {
            let runs = self.box_runs(block, &covered)?;
            let rects = self.moved_rects(block, &covered, moves, &closing.zeroed)?;
            let geometry = PageGeometry {
                rects: &rects,
                frame: &block.frame,
            };
            let boxes = geometry.lines_for_each(&covered_spans(&runs));
            if boxes.is_empty() {
                continue;
            }
            // The page's content is wrapped in `q … Q`, so the boxes after it are
            // drawn at its initial graphics state.
            let space = name_cover_space(doc, block.page_id)?;
            let id = content_stream(doc, block.page_id)?;
            let content = [
                b"q\n".as_slice(),
                &stream_content(doc, id)?,
                b"\nQ\n",
                &encoded(&Content {
                    operations: filled(&space, &boxes),
                })?,
            ]
            .concat();
            doc.set_stream_content(id, content)?;
        }
        Ok(())
    }

    /// The glyph boxes of `block`, read from `pristine`, each `covered` glyph's
    /// moved as far as the text before it on its line moves: back by its
    /// line's shift in `moves`, then by each glyph `removed` and each kern
    /// `zeroed` before it there, as they close up, and on by each space they
    /// stretch there and before it, through the transform each
    /// copy of it is drawn with. A copy its clip hid stays put, hidden: a box
    /// marks only text that showed.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`].
    fn moved_rects(
        &self,
        block: &TextBlock,
        covered: &HashMap<Located, Color>,
        moves: &Moves,
        zeroed: &Zeroed,
    ) -> Result<Vec<GlyphRect>> {
        let mut stream = Streams::new(self.pristine, block.page_id);
        // How far each line has closed up so far, and each covered glyph's move,
        // by its first character: both along the line in text space.
        let mut closed: BTreeMap<u64, f64> = BTreeMap::new();
        let mut moved: BTreeMap<usize, f64> = BTreeMap::new();
        for (index, step) in block.steps.iter().enumerate() {
            let line = closed.entry(step.line).or_insert_with(|| {
                moves
                    .shifts
                    .get(&step.line)
                    .map_or(0.0, |shift| shift.moved)
            });
            *line -= moves.stretches.get(&index).copied().unwrap_or(0.0);
            let gone = match &step.mover {
                Mover::Glyph { glyph, chars, .. } => {
                    let glyph = stream.locate(glyph)?;
                    if covered.contains_key(&glyph) && *line != 0.0 && !chars.is_empty() {
                        moved.insert(chars.start, -*line);
                    }
                    self.removed.contains(&glyph)
                }
                Mover::Kern(address) => {
                    zeroed.contains(&(stream.target(address.stream)?, *address))
                }
            };
            if gone {
                *line += step.advance;
            }
        }
        Ok(block
            .rects
            .iter()
            .map(|rect| match moved.get(&rect.chars.start) {
                Some(&advance) if rect.visible().is_some() => rect.moved(advance),
                _ => rect.clone(),
            })
            .collect())
    }

    /// Each run of `block`'s offset map, read from `pristine`, as covers' boxes
    /// are drawn over it: a gap, glyphs `covered` holds with their color, or
    /// others.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`].
    fn box_runs(
        &self,
        block: &TextBlock,
        covered: &HashMap<Located, Color>,
    ) -> Result<Vec<BoxRun>> {
        let mut stream = Streams::new(self.pristine, block.page_id);
        let mut runs = Vec::new();
        for run in block.offsets.runs() {
            let kind = match &run.source {
                None => RunKind::Gap,
                Some(glyph) => match covered.get(&stream.locate(glyph)?) {
                    Some(&color) => RunKind::Covered(color),
                    None => RunKind::Uncovered,
                },
            };
            runs.push(BoxRun {
                chars: run.chars.clone(),
                kind,
            });
        }
        Ok(runs)
    }
}

/// The glyphs of `blocks`, read from `pristine`, that `detections` delete, by
/// the content stream each is drawn in, each covered one with its advance, and
/// each string's cuts [`resolved`], so the rewrite and the boxes agree on which
/// glyphs are covered.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] as [`Streams::of`] and [`cover_number`], and for a
/// string whose cuts partly overlap: the pages drawing it decode its glyphs
/// differently.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn deletions(
    pristine: &Document,
    blocks: &[TextBlock],
    detections: &[Detection],
) -> Result<(Deletions, Swallowed)> {
    // Each glyph a detection asks to delete, with the color of the cover it
    // asks for, resolved per string before any cover needs its number: a
    // glyph both removed and covered is removed, and needs none.
    let mut on_pages: BTreeMap<u32, Vec<&Detection>> = BTreeMap::new();
    for detection in detections {
        on_pages.entry(detection.page).or_default().push(detection);
    }
    let mut requested: HashMap<(ObjectId, Address), Vec<Cut<Color>>> = HashMap::default();
    let mut swallowed_lines = Swallowed::new();
    for block in blocks {
        let Some(on_page) = on_pages.get(&block.page) else {
            continue;
        };
        let mut stream = Streams::new(pristine, block.page_id);
        let mut request = |glyph: GlyphBytes, cover: Option<Color>| -> Result<()> {
            requested
                .entry((stream.of(&glyph)?, glyph.address))
                .or_default()
                .push(Cut {
                    bytes: glyph.bytes,
                    cover,
                });
            Ok(())
        };
        for detection in on_page {
            for glyph in block.offsets.glyph_bytes(detection.chars.clone()) {
                request(glyph, detection.cover)?;
            }
        }
        let removed = on_page
            .iter()
            .filter(|detection| detection.cover.is_none())
            .map(|detection| detection.chars.clone())
            .collect();
        let (spaces, lines) = swallowed(block, removed);
        for glyph in spaces {
            request(glyph, None)?;
        }
        if !lines.is_empty() {
            swallowed_lines.insert(block.page, lines);
        }
    }
    // Ordered once, so a string that can't be cut is reported the same way
    // every run.
    let mut requested: Vec<_> = requested.into_iter().collect();
    requested.sort_unstable_by_key(|(site, _)| *site);
    let numbers = if detections.iter().any(|d| d.cover.is_some()) {
        numbers(pristine, blocks)?
    } else {
        Numbers::new()
    };
    let mut to_delete = Deletions::new();
    for ((stream, address), cuts) in requested {
        let cuts = resolved(&cuts).ok_or_else(|| {
            Error::redaction(format!(
                "the glyphs at operation {} operand {} of {:?} decode differently on the \
                 pages drawing them, so they cannot be deleted",
                address.at.op, address.at.operand, address.stream
            ))
        })?;
        let cuts = cuts
            .into_iter()
            .map(|cut| {
                let cover = match cut.cover {
                    Some(color) => {
                        let site = GlyphSite {
                            address,
                            byte_start: cut.bytes.start,
                        };
                        let number = cover_number(&numbers, Located { stream, site })?;
                        Some(Covering { number, color })
                    }
                    None => None,
                };
                Ok(Cut {
                    bytes: cut.bytes,
                    cover,
                })
            })
            .collect::<Result<_>>()?;
        to_delete.entry(stream).or_default().insert(address, cuts);
    }
    check_boundaries(pristine, blocks, &to_delete)?;
    Ok((to_delete, swallowed_lines))
}

/// The spaces the `removed` character ranges of `block` take with them: where
/// a removal leaves a space either side of it along its line (or starts the
/// line, or the page's text, and leaves one after it), the one after it goes,
/// so one is left. A space a glyph draws, on the removal's line or the one
/// that runs on from it, is deleted; a gap before the line that runs on, after
/// the removal or after that glyph, is closed up; a gap a `TJ` number makes is
/// zeroed with the removal before it already. Returns the space glyphs to
/// delete, and the lines whose gap before them closes up.
fn swallowed(
    block: &TextBlock,
    mut removed: Vec<Range<usize>>,
) -> (Vec<GlyphBytes>, BTreeSet<u64>) {
    let mut glyphs = Vec::new();
    let mut lines = BTreeSet::new();
    if removed.is_empty() {
        return (glyphs, lines);
    }
    removed.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(removed.len());
    for range in removed.into_iter().filter(|range| !range.is_empty()) {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    let chars: Vec<char> = block.text.chars().collect();
    let along = Along::of(block);
    for range in merged {
        if !along.spaced_before(&chars, range.start) || chars.get(range.end) != Some(&' ') {
            continue;
        }
        let Some(last) = along.line_at(range.end - 1) else {
            continue;
        };
        // The space is a glyph, the gap before the line after it, or both: a
        // space glyph and the stretch past it to the next word, as justified
        // text draws it. A glyph drawing text past the space keeps it.
        let mut space: Vec<GlyphBytes> = Vec::new();
        let mut spaced = true;
        for (drawn, glyph) in block.offsets.glyphs(range.end..range.end + 1) {
            spaced &= chars
                .get(drawn)
                .is_some_and(|drawn| drawn.iter().all(|c| c.is_whitespace()));
            space.push(glyph);
        }
        if !spaced {
            continue;
        }
        let (mut on, mut at) = (last, range.end - 1);
        if !space.is_empty() {
            match along.line_at(range.end) {
                Some(line) if line == last || along.after(line) == Some(last) => {
                    (on, at) = (line, range.end);
                }
                _ => continue,
            }
            glyphs.extend(space);
        }
        if let Some(next) = along.next(on, at) {
            lines.insert(next);
        }
    }
    (glyphs, lines)
}

/// The lines of a page's text, as [`swallowed`] follows them along: the line
/// each glyph is on, the glyphs each line draws, and the lines that run on
/// from each.
struct Along<'a> {
    block: &'a TextBlock,
    /// The line each glyph drawing characters is on, by its first character.
    line_of: BTreeMap<usize, u64>,
    /// The characters of each glyph each line draws, by the first.
    drawn: HashMap<u64, BTreeMap<usize, usize>>,
    /// The lines that continue each line, in the order they are drawn.
    continued: HashMap<u64, Vec<u64>>,
}

impl<'a> Along<'a> {
    /// The lines of `block`'s text.
    fn of(block: &'a TextBlock) -> Self {
        let mut line_of = BTreeMap::new();
        let mut drawn: HashMap<u64, BTreeMap<usize, usize>> = HashMap::default();
        for step in &block.steps {
            if let Mover::Glyph { chars, .. } = &step.mover
                && !chars.is_empty()
            {
                line_of.insert(chars.start, step.line);
                drawn
                    .entry(step.line)
                    .or_default()
                    .insert(chars.start, chars.end);
            }
        }
        let mut continued: HashMap<u64, Vec<u64>> = HashMap::default();
        for (&line, start) in &block.starts {
            if let Some(after) = start.after.filter(|_| start.continues) {
                continued.entry(after).or_default().push(line);
            }
        }
        Self {
            block,
            line_of,
            drawn,
            continued,
        }
    }

    /// The line the glyph drawing the character `at` is on.
    fn line_at(&self, at: usize) -> Option<u64> {
        self.line_of.range(..=at).next_back().map(|(_, &line)| line)
    }

    /// The line `line` continues, if it continues one.
    fn after(&self, line: u64) -> Option<u64> {
        let start = self.block.starts.get(&line)?;
        start.after.filter(|_| start.continues)
    }

    /// The first character `line` draws.
    fn first(&self, line: u64) -> Option<usize> {
        self.drawn.get(&line)?.keys().next().copied()
    }

    /// Whether a space, or the start of its line or of the page's text, comes
    /// before the character `at` of `chars` along its line: where `at` starts
    /// a line that continues another, the glyph that line ended on before it
    /// ends in a space, or the gap between them is one; elsewhere the character
    /// before it is.
    fn spaced_before(&self, chars: &[char], at: usize) -> bool {
        if at == 0 {
            return true;
        }
        let line = self.line_of.get(&at).copied();
        let Some(line) = line.filter(|&line| self.first(line) == Some(at)) else {
            return chars.get(at - 1) == Some(&' ');
        };
        let Some(start) = self.block.starts.get(&line) else {
            return true;
        };
        let Some(after) = start.after.filter(|_| start.continues) else {
            return true;
        };
        let ended = self
            .drawn
            .get(&after)
            .and_then(|drawn| drawn.range(..at).next_back());
        ended.is_some_and(|(_, &end)| {
            end.checked_sub(1).and_then(|last| chars.get(last)) == Some(&' ')
        }) || start.gap >= -WORD_GAP / 1000.0 * start.scale.abs()
    }

    /// The line that runs on from `on` after its character `at`, if nothing
    /// more of `on` is drawn before it.
    fn next(&self, on: u64, at: usize) -> Option<u64> {
        let next = self
            .continued
            .get(&on)?
            .iter()
            .copied()
            .find(|&line| self.first(line).is_some_and(|first| first > at))?;
        let first = self.first(next)?;
        let more = self
            .drawn
            .get(&on)
            .and_then(|drawn| drawn.range(at + 1..).next());
        more.is_none_or(|(&more, _)| more > first).then_some(next)
    }
}

/// Check that every drawing of a string `to_delete` cuts, on every page of
/// `blocks`, read from `pristine`, decodes its glyphs where the cuts do: a form
/// a page draws in a font of its own decodes the same bytes as other glyphs,
/// and cutting one page's glyph would split another's.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] for a cut a glyph drawn elsewhere overlaps without
/// matching it, and as [`Streams::of`].
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn check_boundaries(
    pristine: &Document,
    blocks: &[TextBlock],
    to_delete: &Deletions,
) -> Result<()> {
    // Each string's cuts, found once per glyph drawn.
    let string_cuts: HashMap<(ObjectId, Address), &[Cut]> = to_delete
        .iter()
        .flat_map(|(&id, sites)| {
            sites
                .iter()
                .map(move |(&address, cuts)| ((id, address), cuts.as_slice()))
        })
        .collect();
    for block in blocks {
        let mut stream = Streams::new(pristine, block.page_id);
        for step in &block.steps {
            let Mover::Glyph { glyph, .. } = &step.mover else {
                continue;
            };
            let id = stream.of(glyph)?;
            let Some(cuts) = string_cuts.get(&(id, glyph.address)) else {
                continue;
            };
            // The cuts are sorted and apart, so only the first ending past
            // the glyph's start can overlap it without matching it.
            let drawn = &glyph.bytes;
            let first = cuts.partition_point(|cut| cut.bytes.end <= drawn.start);
            let splits = cuts
                .get(first)
                .is_some_and(|cut| cut.bytes.start < drawn.end && cut.bytes != *drawn);
            if splits {
                let address = glyph.address;
                return Err(Error::redaction(format!(
                    "page {} decodes the glyphs at operation {} operand {} of {:?} unlike \
                     another drawing of them, so they cannot be deleted",
                    block.page, address.at.op, address.at.operand, address.stream
                )));
            }
        }
    }
    Ok(())
}

/// The `TJ` number that moves the pen as each glyph of `blocks`, read from
/// `pristine`, is drawn, where it is drawn: `None` where no number does (at
/// font size 0), or where two drawings of it are spaced differently, on one
/// page or on two drawing one form. A covered glyph's number is written once
/// into its stream, so it must space every drawing of it.
///
/// # Errors
///
/// As [`Streams::of`].
fn numbers(pristine: &Document, blocks: &[TextBlock]) -> Result<Numbers> {
    let mut numbers = Numbers::new();
    for block in blocks {
        let mut stream = Streams::new(pristine, block.page_id);
        for step in &block.steps {
            let Mover::Glyph { glyph, number, .. } = &step.mover else {
                continue;
            };
            let (glyph, number) = (stream.locate(glyph)?, *number);
            numbers
                .entry(glyph)
                .and_modify(|drawn| {
                    if *drawn != number {
                        *drawn = None;
                    }
                })
                .or_insert(number);
        }
    }
    Ok(numbers)
}

/// The `TJ` number that takes the place of the covered `glyph`: its advance, as
/// `numbers` gives it.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] for a glyph no number spaces as it is drawn: at
/// font size 0, or drawn more than once with different spacings. It can't be
/// covered in place.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn cover_number(numbers: &Numbers, glyph: Located) -> Result<f64> {
    numbers.get(&glyph).copied().flatten().ok_or_else(|| {
        let address = glyph.site.address;
        Error::redaction(format!(
            "the covered glyph at operation {} operand {} of {:?} is spaced by no `TJ` number \
             as it is drawn (at font size 0, or drawn more than once with different \
             spacings); it can't be covered in place",
            address.at.op, address.at.operand, address.stream
        ))
    })
}

/// The calibrated RGB colour space covers are drawn in (8.6.5.3): sRGB's white
/// point, primaries and, close to its curve, a gamma of 2.2. Unlike
/// `DeviceRGB`, a page's `DefaultRGB` (8.6.5.6) doesn't remap it, and a
/// document whose output intent isn't RGB can still use it.
fn cover_space() -> Object {
    let reals = |values: &[f64]| Object::Array(values.iter().copied().map(Object::Real).collect());
    Object::Array(vec![
        Object::Name(b"CalRGB".to_vec()),
        Object::Dictionary(dictionary! {
            "WhitePoint" => reals(&[0.9505, 1.0, 1.089]),
            "Gamma" => reals(&[2.2, 2.2, 2.2]),
            "Matrix" => reals(&[
                0.4124, 0.2126, 0.0193, 0.3576, 0.7152, 0.1192, 0.1805, 0.0722, 0.9505,
            ]),
        }),
    ])
}

/// Name [`cover_space`] among the colour spaces of the page `page` of `doc`,
/// under a name the page doesn't use, and return the name. The page's
/// resources, and their colour spaces, are copied onto it before the name is
/// added, so a dictionary other pages share is left as it was.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if the page, its resources, or their colour
/// spaces can't be read.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn name_cover_space(doc: &mut Document, page: ObjectId) -> Result<Vec<u8>> {
    let malformed = |e: lopdf::Error| Error::malformed(format!("page {page:?}'s resources: {e}"));
    let dictionary = |doc: &Document, object: Option<&Object>| -> Result<Dictionary> {
        let Some(object) = object else {
            return Ok(Dictionary::new());
        };
        let (_, object) = doc.dereference(object).map_err(malformed)?;
        Ok(object.as_dict().map_err(malformed)?.clone())
    };
    let mut resources = dictionary(
        doc,
        doc.get_dictionary(page)
            .map_err(malformed)?
            .get(b"Resources")
            .ok(),
    )?;
    let mut spaces = dictionary(doc, resources.get(b"ColorSpace").ok())?;
    let name = (0..)
        .map(|n| format!("Cover{n}").into_bytes())
        .find(|name| !spaces.has(name))
        .unwrap_or_default();
    spaces.set(name.clone(), cover_space());
    resources.set("ColorSpace", spaces);
    doc.get_dictionary_mut(page)
        .map_err(malformed)?
        .set("Resources", resources);
    Ok(name)
}

/// The operations filling each of `boxes` in its color, in the colour space
/// named `space`, in a graphics state of their own: one fill per run of boxes
/// of one color.
fn filled(space: &[u8], boxes: &[(Color, DeviceRect)]) -> Vec<Operation> {
    let mut operations = vec![
        Operation::new("q", Vec::new()),
        Operation::new("cs", vec![Object::Name(space.to_vec())]),
    ];
    for run in boxes.chunk_by(|(a, _), (b, _)| a == b) {
        let (color, _) = run[0];
        let rgb = [color.r, color.g, color.b].map(|c| Object::Real(f64::from(c) / 255.0));
        operations.push(Operation::new("sc", rgb.to_vec()));
        for (_, rect) in run {
            let corners = [
                rect.min_x,
                rect.min_y,
                rect.max_x - rect.min_x,
                rect.max_y - rect.min_y,
            ];
            operations.push(Operation::new("re", corners.map(Object::Real).to_vec()));
        }
        operations.push(Operation::new("f", Vec::new()));
    }
    operations.push(Operation::new("Q", Vec::new()));
    operations
}

/// The character ranges of the covered runs of one page's `runs`, with their
/// color, each run of glyphs covered in one color joined across the gaps
/// between them.
fn covered_spans(runs: &[BoxRun]) -> Vec<(Color, Range<usize>)> {
    let mut spans: Vec<(Color, Range<usize>)> = Vec::new();
    let mut open = false;
    for BoxRun { chars, kind } in runs {
        let joins = |color: Color| match kind {
            RunKind::Gap => true,
            RunKind::Covered(next) => *next == color,
            RunKind::Uncovered => false,
        };
        match (spans.last_mut(), kind) {
            // A gap after covered glyphs joins them to any of the same color
            // that follow it; one that ends the span holds no glyph, so draws
            // no box.
            (Some((color, last)), _) if open && joins(*color) && last.end == chars.start => {
                last.end = chars.end;
            }
            (_, RunKind::Covered(color)) => {
                spans.push((*color, chars.clone()));
                open = true;
            }
            _ => open = false,
        }
    }
    spans
}

/// Whether the moves `a` and `b` run the same way, to within rounding.
fn parallel(a: Vector, b: Vector) -> bool {
    let lengths = a.length() * b.length();
    a.dot(b) > 0.0 && a.cross(b).abs() <= lengths * 1e-9
}

/// Each glyph `to_delete` cuts that `keep` keeps, where it is drawn.
fn located_set(to_delete: &Deletions, keep: impl Fn(&Cut) -> bool) -> HashSet<Located> {
    located(to_delete, |cut| keep(cut).then_some(()))
        .into_keys()
        .collect()
}

/// Each glyph `to_delete` cuts that `pick` picks, where it is drawn, with what
/// `pick` picks of it.
fn located<T>(to_delete: &Deletions, pick: impl Fn(&Cut) -> Option<T>) -> HashMap<Located, T> {
    let mut found = HashMap::default();
    for (&stream, sites) in to_delete {
        for (&address, cuts) in sites {
            for cut in cuts {
                if let Some(picked) = pick(cut) {
                    let site = GlyphSite {
                        address,
                        byte_start: cut.bytes.start,
                    };
                    found.insert(Located { stream, site }, picked);
                }
            }
        }
    }
    found
}

/// The content stream each glyph of one page is drawn in: the page's one
/// content stream, looked up once, or a form's.
struct Streams<'a> {
    doc: &'a Document,
    page: ObjectId,
    content: Option<ObjectId>,
}

impl<'a> Streams<'a> {
    fn new(doc: &'a Document, page: ObjectId) -> Self {
        Self {
            doc,
            page,
            content: None,
        }
    }

    /// `glyph`, in the stream it is drawn in.
    ///
    /// # Errors
    ///
    /// As [`content_stream`].
    fn locate(&mut self, glyph: &GlyphBytes) -> Result<Located> {
        Ok(Located {
            stream: self.of(glyph)?,
            site: glyph.site(),
        })
    }

    /// The stream `glyph` is drawn in.
    ///
    /// # Errors
    ///
    /// As [`content_stream`].
    fn of(&mut self, glyph: &GlyphBytes) -> Result<ObjectId> {
        self.target(glyph.address.stream)
    }

    /// The stream `target` names.
    ///
    /// # Errors
    ///
    /// As [`content_stream`].
    fn target(&mut self, target: StreamTarget) -> Result<ObjectId> {
        Ok(match target {
            StreamTarget::PageContent => match self.content {
                Some(id) => id,
                None => *self.content.insert(content_stream(self.doc, self.page)?),
            },
            StreamTarget::XObject(id) => id,
        })
    }
}

/// The one content stream of the page `page`.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] for a page whose content is not one stream: the
/// rebuild writes each page's as one, so a page of several is not the document
/// its text was read from.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn content_stream(doc: &Document, page: ObjectId) -> Result<ObjectId> {
    match doc.get_page_contents(page).as_slice() {
        [id] => Ok(*id),
        _ => Err(Error::redaction(format!(
            "page {page:?}'s content is not one stream, so its glyphs cannot be located"
        ))),
    }
}

/// The decoded content of the stream `id`.
fn stream_content(doc: &Document, id: ObjectId) -> Result<Vec<u8>> {
    doc.get_object(id)
        .and_then(Object::as_stream)
        .map_err(|e| Error::malformed(format!("content stream {id:?}: {e}")))?
        .decoded()
}

/// The code of `glyph`, drawn on `block`'s page, against its font's
/// `/ToUnicode` CMap; `None` for a font with none.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] if the glyph names no font of the page, or spells
/// no code.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn glyph_code(block: &TextBlock, glyph: &GlyphBytes) -> Result<Option<Code>> {
    let font = block
        .fonts
        .get(usize::from(glyph.font))
        .ok_or_else(|| Error::redaction(format!("page {} glyph names no font", block.page)))?;
    let Some(cmap) = font.to_unicode else {
        return Ok(None);
    };
    let len = glyph.bytes.len();
    if !(1..=4).contains(&len) {
        return Err(missing_glyph(&glyph.address));
    }
    Ok(Some((cmap, len, glyph.code)))
}

/// `codes`, each as its bytes, by its CMap.
fn ordered(codes: HashSet<Code>) -> Codes {
    let mut ordered = Codes::new();
    for (cmap, len, code) in codes {
        let bytes = code.to_be_bytes();
        ordered
            .entry(cmap)
            .or_default()
            .insert(bytes[bytes.len() - len..].to_vec());
    }
    ordered
}

/// The error for a glyph whose bytes are not at the `address` the walk
/// recorded.
fn missing_glyph(address: &Address) -> Error {
    Error::redaction(format!(
        "no glyph at operation {} operand {} of {:?}; its text cannot be deleted",
        address.at.op, address.at.operand, address.stream
    ))
}

/// Delete the glyphs `sites` cuts from each exact string, high-to-low so
/// earlier offsets stay valid, and return the kerns zeroed and the covers the
/// strings take back, each covered run of glyphs as one `TJ` number of exactly
/// its advance, for [`put_covers`].
///
/// Deleting a removed glyph's bytes alone is not enough to redact text: a `TJ`
/// array interleaves strings with numeric position adjustments (kerns, in
/// thousandths of an em), and those numbers, plus the advances of the removed
/// glyphs, still encode where the deleted text sat and how wide it was, enough
/// to reconstruct it (the sub-pixel glyph-position leak). So the numeric
/// adjustments next to a removed glyph are zeroed too: those before a `TJ`
/// string element that lost its first glyph, and those after one that lost its
/// last, destroying the positional residue. The surviving text reflows (there
/// are no font metrics here to preserve exact layout); a caller needing
/// pixel-faithful layout uses the raster path instead. A covered glyph keeps
/// its place on purpose, so the adjustments beside it stay. A word space
/// before an array's first glyph is part of the removal, and the numbers
/// stretching a space glyph before a removal stay, as `spacing` says of the
/// array.
fn apply_deletions(
    content: &mut Content,
    sites: &BTreeMap<Address, Vec<Cut>>,
    spacing: &Spacing,
) -> Result<(BTreeSet<Address>, TakesBack)> {
    // Each `TJ` array's strings that lose their first or last glyph, by
    // index, for each array: its kerns are zeroed once every string is
    // drained, in one pass however many lost glyphs.
    let mut edges: BTreeMap<(StreamTarget, OperandAt), Edges> = BTreeMap::new();
    let mut covers = TakesBack::new();
    for (address, cuts) in sites {
        let bytes = string_at(content, address).ok_or_else(|| missing_glyph(address))?;
        let drained = drain(bytes, cuts).ok_or_else(|| missing_glyph(address))?;
        if let Some(k) = address.item {
            // Recorded even for a string that lost no end, so one emptied by
            // covers still counts as having drawn a glyph.
            let edge = edges
                .entry((address.stream, address.at))
                .or_default()
                .entry(k)
                .or_default();
            edge.first |= drained.lost.first;
            edge.last |= drained.lost.last;
        }
        if !drained.covers.is_empty() {
            covers.insert(
                *address,
                TakenBack {
                    lead: None,
                    covers: drained.covers,
                },
            );
        }
    }
    let mut zeroed = BTreeSet::new();
    let none = Kept::default();
    for (&(stream, at), edges) in &edges {
        if let Some(Object::Array(items)) = content.operations[at.op].operands.get_mut(at.operand) {
            let kept = spacing.get(&(stream, at)).unwrap_or(&none);
            zeroed.extend(
                zero_kerns(items, edges, kept)
                    .into_iter()
                    .map(|item| Address {
                        stream,
                        at,
                        item: Some(item),
                    }),
            );
        }
    }
    Ok((zeroed, covers))
}

/// Put each covered run back where it was drained from, as the `TJ` number
/// `strings` gives it at its offset in its drained string, and each of `leads`
/// before the string it names: each `TJ` array with such elements is rebuilt
/// once, its elements split around their numbers; a string shown by `Tj`, `'`
/// or `"` becomes a `TJ` array, the line move and spacing `'` and `"` make
/// written as their own operators, last operation first so earlier addresses
/// stay valid. An empty clip follows each `ET` `emptied` names.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] for an address that no longer names a string, or
/// an `emptied` operation that is not an `ET`.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn put_covers(
    content: &mut Content,
    mut strings: TakesBack,
    leads: BTreeMap<Address, f64>,
    emptied: &BTreeSet<usize>,
) -> Result<()> {
    for (address, number) in leads {
        strings.entry(address).or_default().lead = Some(number);
    }
    // Each `TJ` array's covered elements, by index, split once every string
    // is known, so the array is rebuilt in one pass.
    let mut arrays: BTreeMap<OperandAt, BTreeMap<usize, Vec<Object>>> = BTreeMap::new();
    let mut shown = Vec::new();
    for (address, TakenBack { lead, covers }) in strings.into_iter().rev() {
        let operand = content
            .operations
            .get_mut(address.at.op)
            .and_then(|op| op.operands.get_mut(address.at.operand))
            .ok_or_else(|| missing_glyph(&address))?;
        match (operand, address.item) {
            (Object::Array(items), Some(k)) => {
                let Some(Object::String(bytes, format)) = items.get(k) else {
                    return Err(missing_glyph(&address));
                };
                arrays
                    .entry(address.at)
                    .or_default()
                    .insert(k, split(bytes, *format, lead, &covers));
            }
            (Object::String(bytes, format), None) => {
                shown.push(ShownString {
                    op: address.at.op,
                    pieces: split(bytes, *format, lead, &covers),
                });
            }
            _ => return Err(missing_glyph(&address)),
        }
    }
    for (at, mut pieces_at) in arrays {
        if let Some(Object::Array(items)) = content.operations[at.op].operands.get_mut(at.operand) {
            let mut rebuilt = Vec::with_capacity(items.len() + pieces_at.len());
            for (k, item) in mem::take(items).into_iter().enumerate() {
                match pieces_at.remove(&k) {
                    Some(pieces) => rebuilt.extend(pieces),
                    None => rebuilt.push(item),
                }
            }
            *items = rebuilt;
        }
    }
    // Each operation replaced: a shown string by its `TJ`, an emptied clip's
    // `ET` by itself and a clip to nothing; all of them last first, so the
    // earlier indices stay valid.
    let mut splices: BTreeMap<usize, Vec<Operation>> = BTreeMap::new();
    for ShownString { op, pieces } in shown {
        let operation = &content.operations[op];
        let tj = Operation::new("TJ", vec![Object::Array(pieces)]);
        let ops = match operation.operator.as_str() {
            "'" => vec![Operation::new("T*", Vec::new()), tj],
            "\"" => {
                let spacing =
                    |index: usize| operation.operands.get(index).cloned().into_iter().collect();
                vec![
                    Operation::new("Tw", spacing(0)),
                    Operation::new("Tc", spacing(1)),
                    Operation::new("T*", Vec::new()),
                    tj,
                ]
            }
            _ => vec![tj],
        };
        splices.insert(op, ops);
    }
    for &end in emptied {
        let Some(et) = content.operations.get(end).filter(|op| op.operator == "ET") else {
            return Err(Error::redaction(format!(
                "operation {end} is not the `ET` its text object was read to end with"
            )));
        };
        let nothing = vec![Object::Integer(0); 4];
        splices.insert(
            end,
            vec![
                et.clone(),
                Operation::new("re", nothing),
                Operation::new("W", Vec::new()),
                Operation::new("n", Vec::new()),
            ],
        );
    }
    for (op, ops) in splices.into_iter().rev() {
        content.operations.splice(op..=op, ops);
    }
    Ok(())
}

/// The string `bytes`, of `format`, split around each of `covers`' numbers at
/// its offset, as the elements of a `TJ` array, after `lead` if there is one:
/// no empty string.
fn split(bytes: &[u8], format: StringFormat, lead: Option<f64>, covers: &[Cover]) -> Vec<Object> {
    let mut pieces: Vec<Object> = lead.map(Object::Real).into_iter().collect();
    let mut at = 0;
    let string = |range: Range<usize>, pieces: &mut Vec<Object>| {
        if !range.is_empty() {
            pieces.push(Object::String(bytes[range].to_vec(), format));
        }
    };
    for &Cover { offset, number } in covers {
        string(at..offset, &mut pieces);
        pieces.push(Object::Real(number));
        at = offset;
    }
    string(at..bytes.len(), &mut pieces);
    pieces
}

/// The bytes of the string `address` names in `content`: an operand, or an
/// element of a `TJ` array; `None` when it names no string.
fn string_at<'c>(content: &'c mut Content, address: &Address) -> Option<&'c mut Vec<u8>> {
    let operand = content
        .operations
        .get_mut(address.at.op)?
        .operands
        .get_mut(address.at.operand)?;
    match (operand, address.item) {
        (Object::String(bytes, _), None) => Some(bytes),
        (Object::Array(items), Some(k)) => match items.get_mut(k)? {
            Object::String(bytes, _) => Some(bytes),
            _ => None,
        },
        _ => None,
    }
}

/// What draining one string's cuts did: which of its ends it lost to a removal,
/// and where each covered run's `TJ` number goes in what is left.
struct Drained {
    lost: Lost,
    covers: Vec<Cover>,
}

/// The glyph `cuts` of one string, sorted, each byte range once. The same glyph
/// can be cut more than once (a ligature whose one code spans several detected
/// characters, or overlapping detections); draining it twice would consume
/// later, still-valid bytes. A glyph both removed and covered is removed.
/// `None` when two cuts partly overlap: the pages drawing the string decode its
/// glyphs differently.
fn resolved<C: Clone>(cuts: &[Cut<C>]) -> Option<Vec<Cut<C>>> {
    let mut sorted = cuts.to_vec();
    sorted.sort_by_key(|cut| (cut.bytes.start, cut.bytes.end));
    let mut merged: Vec<Cut<C>> = Vec::with_capacity(sorted.len());
    for cut in sorted {
        match merged.last_mut() {
            Some(last) if last.bytes == cut.bytes => {
                if cut.cover.is_none() {
                    last.cover = None;
                }
            }
            Some(last) if cut.bytes.start < last.bytes.end => return None,
            _ => merged.push(cut),
        }
    }
    Some(merged)
}

/// Drain the glyph `cuts` from `bytes`, [`resolved`] as [`deletions`] leaves
/// them, in one pass that moves each kept run of bytes down once; `None` when
/// one is past its end. Each run of covered glyphs leaves one number, the sum
/// of their advances, at the offset they leave in the drained string.
fn drain(bytes: &mut Vec<u8>, cuts: &[Cut]) -> Option<Drained> {
    let len = bytes.len();
    if cuts
        .iter()
        .any(|cut| cut.bytes.end > len || cut.bytes.start > cut.bytes.end)
    {
        return None;
    }
    let removed = |cut: &&Cut| cut.cover.is_none();
    let lost = Lost {
        first: cuts
            .first()
            .filter(removed)
            .is_some_and(|cut| cut.bytes.start == 0),
        last: cuts
            .last()
            .filter(removed)
            .is_some_and(|cut| cut.bytes.end == len),
    };
    let mut covers: Vec<Cover> = Vec::new();
    let mut drained = 0;
    for cut in cuts {
        if let Some(Covering { number, .. }) = cut.cover {
            let offset = cut.bytes.start - drained;
            match covers.last_mut() {
                Some(cover) if cover.offset == offset => cover.number += number,
                _ => covers.push(Cover { offset, number }),
            }
        }
        drained += cut.bytes.len();
    }
    // The kept bytes between the cuts, moved down once each.
    let mut kept = 0;
    let mut from = 0;
    for (start, end) in cuts
        .iter()
        .map(|cut| (cut.bytes.start, cut.bytes.end))
        .chain([(len, len)])
    {
        bytes.copy_within(from..start, kept);
        kept += start - from;
        from = end;
    }
    bytes.truncate(kept);
    Some(Drained { lost, covers })
}

/// What a `TJ` string lost: its first glyph, its last, or both.
#[derive(Debug, Default, Clone, Copy)]
struct Lost {
    first: bool,
    last: bool,
}

/// What each string of one `TJ` array lost, by its index in the array.
type Edges = BTreeMap<usize, Lost>;

/// What one `TJ` array keeps of the space beside a removal, as [`zero_kerns`]
/// takes it.
#[derive(Debug, Default)]
struct Kept {
    /// Whether its first glyph follows a removed one: a word space before that
    /// glyph is part of the removal.
    after_removal: bool,
    /// The numbers, by index, after a kept space glyph and before a removed
    /// one: they stretch the word space left where the removal was, however
    /// small.
    stretching: BTreeSet<usize>,
}

/// Zero the numeric position adjustments of the `TJ` array `items` beside a
/// deleted glyph: those after a string that lost its last glyph, and those
/// before one that lost its first, each up to the nearest string that drew a
/// glyph before any deletion (one empty all along sets nothing apart). `edges`
/// gives what each string lost. Numbers before a deletion that together move
/// the pen on by a word space ([`WORD_GAP`]) are kept: they space the words of
/// the line, not the glyph after them, and are the one space left where the
/// removed text was; but not those before every string that drew a glyph
/// where `kept` says the array follows a removal, as the glyph before them was
/// removed too. Those `kept` says stretch a space glyph before a deletion stay
/// however small. One pass each way, so every element is visited twice
/// however many strings lost glyphs.
///
/// The numbers are zeroed in place rather than removed: other [`Deletions`]
/// entries for the same operation address array elements by index, so removing
/// an element would invalidate those indices. A zero adjustment draws nothing
/// and carries no position information. Returns the index of each number
/// zeroed.
fn zero_kerns(items: &mut [Object], edges: &Edges, kept: &Kept) -> BTreeSet<usize> {
    let mut zeroed = BTreeSet::new();
    let first = items
        .iter()
        .enumerate()
        .position(|(index, item)| drew(index, item, edges))
        .unwrap_or(items.len());
    let forward = items.iter_mut().enumerate();
    zero_beyond(forward, edges, |lost| lost.last, |_| false, &mut zeroed);
    let gaps = gaps(items, edges);
    let backward = items.iter_mut().enumerate().rev();
    let word_gap = |index: usize| {
        kept.stretching.contains(&index)
            || gaps.get(&index).is_some_and(|&gap| gap <= WORD_GAP)
                && !(kept.after_removal && index < first)
    };
    zero_beyond(backward, edges, |lost| lost.first, word_gap, &mut zeroed);
    zeroed
}

/// One pass of [`zero_kerns`] over `items` in the order given: the numbers
/// following a string whose glyph at the `end` facing them was deleted are
/// zeroed, up to the next string that drew a glyph before any deletion, but
/// those `kept`, by their index.
fn zero_beyond<'a>(
    items: impl Iterator<Item = (usize, &'a mut Object)>,
    edges: &Edges,
    end: impl Fn(&Lost) -> bool,
    kept: impl Fn(usize) -> bool,
    zeroed: &mut BTreeSet<usize>,
) {
    let mut zeroing = false;
    for (index, item) in items {
        match item {
            Object::Integer(_) if zeroing && !kept(index) => {
                *item = Object::Integer(0);
                zeroed.insert(index);
            }
            Object::Real(_) if zeroing && !kept(index) => {
                *item = Object::Real(0.0);
                zeroed.insert(index);
            }
            Object::Integer(_) | Object::Real(_) => {}
            Object::String(..) if drew(index, item, edges) => {
                zeroing = edges.get(&index).is_some_and(&end);
            }
            Object::String(..) => {}
            _ => zeroing = false,
        }
    }
}

/// The gap each number of the `TJ` array `items` is part of, by its index: the
/// sum of the numbers between the strings either side of it that drew a glyph
/// before any deletion, as `edges` gives them, so `-150 -150` is the word space
/// `-300` is.
fn gaps(items: &[Object], edges: &Edges) -> BTreeMap<usize, f64> {
    let mut gaps = BTreeMap::new();
    let mut run: Vec<usize> = Vec::new();
    let mut sum = 0.0;
    for (index, item) in items
        .iter()
        .enumerate()
        .chain([(items.len(), &Object::Null)])
    {
        if matches!(item, Object::String(..)) && !drew(index, item, edges) {
            continue;
        }
        let number = item.as_number();
        match number {
            Some(number) => {
                run.push(index);
                sum += number;
            }
            None => {
                gaps.extend(run.drain(..).map(|at| (at, sum)));
                sum = 0.0;
            }
        }
    }
    gaps
}

/// Whether `item`, at `index` of a `TJ` array whose strings lost what `edges`
/// gives, is a string that drew a glyph before any deletion: one that lost one
/// or still has bytes.
fn drew(index: usize, item: &Object, edges: &Edges) -> bool {
    matches!(item, Object::String(bytes, _) if edges.contains_key(&index) || !bytes.is_empty())
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use lopdf::content::{Content, Operation};

    use super::*;

    /// A single `TJ` operation whose array is `elems`.
    fn tj(elems: Vec<Object>) -> Content {
        Content {
            operations: vec![Operation::new("TJ", vec![Object::Array(elems)])],
        }
    }

    /// Delete `sites` from `content` and put back what they cover.
    fn covered(content: &mut Content, sites: &BTreeMap<Address, Vec<Cut>>) {
        let (_, covers) = apply_deletions(content, sites, &Spacing::new()).unwrap();
        put_covers(content, covers, BTreeMap::new(), &BTreeSet::new()).unwrap();
    }

    /// The array of the first `TJ` operation.
    fn tj_array(content: &Content) -> &[Object] {
        match content.operations[0].operands.first() {
            Some(Object::Array(a)) => a,
            _ => panic!("not a TJ array"),
        }
    }

    /// The deletions of `ranges` from each `TJ` array element `item` of the
    /// first operation of the one stream these tests edit.
    fn deletions(
        items: impl IntoIterator<Item = (usize, Vec<(usize, usize)>)>,
    ) -> BTreeMap<Address, Vec<Cut>> {
        items
            .into_iter()
            .map(|(item, ranges)| {
                let address = Address {
                    stream: StreamTarget::PageContent,
                    at: OperandAt { op: 0, operand: 0 },
                    item: Some(item),
                };
                let cuts = ranges
                    .into_iter()
                    .map(|(start, end)| Cut {
                        bytes: start..end,
                        cover: None,
                    })
                    .collect();
                (address, cuts)
            })
            .collect()
    }

    /// Deleting every glyph of a `TJ` string element empties it AND zeroes the
    /// numeric position adjustments on both sides, so no positional residue of
    /// the removed glyphs survives. The neighbours of the untouched string keep
    /// their values.
    #[test]
    fn emptying_a_tj_string_zeroes_its_kern_neighbors() {
        // [(Sec) -40 (ret) -55 ( Agent)] — delete "ret" (item 2, bytes 0..3).
        let mut content = tj(vec![
            Object::string_literal("Sec"),
            (-40).into(),
            Object::string_literal("ret"),
            (-55).into(),
            Object::string_literal(" Agent"),
        ]);
        let to_delete = deletions([(2, vec![(0, 3)])]);
        apply_deletions(&mut content, &to_delete, &Spacing::new()).unwrap();

        let arr = tj_array(&content);
        // "ret" is now empty; both adjacent kerns (-40 before, -55 after) zeroed.
        assert_eq!(arr[0], Object::string_literal("Sec"));
        assert_eq!(arr[1], Object::Integer(0), "left kern not zeroed");
        assert_matches!(&arr[2], Object::String(b, _) if b.is_empty());
        assert_eq!(arr[3], Object::Integer(0), "right kern not zeroed");
        assert_eq!(arr[4], Object::string_literal(" Agent"));
    }

    /// Two cuts that partly overlap mean the pages drawing the string decode
    /// its glyphs differently: they don't resolve, so nothing is drained.
    #[test]
    fn partly_overlapping_cuts_are_refused() {
        let cut = |start, end| Cut::<Covering> {
            bytes: start..end,
            cover: None,
        };
        assert_eq!(resolved(&[cut(0, 1), cut(0, 2)]), None);
        assert_eq!(resolved(&[cut(0, 2), cut(0, 2)]), Some(vec![cut(0, 2)]));
    }

    /// Draining moves the bytes between the cuts down once, and a covered run's
    /// number goes where its glyphs began in what is left.
    #[test]
    fn draining_keeps_the_bytes_between_cuts() {
        let mut bytes = b"abcdef".to_vec();
        let cuts = [
            Cut {
                bytes: 1..2,
                cover: None,
            },
            Cut {
                bytes: 3..5,
                cover: Some(Covering {
                    number: -500.0,
                    color: Color::BLACK,
                }),
            },
        ];
        let drained = drain(&mut bytes, &cuts).unwrap();
        assert_eq!(bytes, b"acf");
        assert_eq!(
            drained.covers,
            [Cover {
                offset: 2,
                number: -500.0
            }]
        );
    }

    /// Covers in several strings of one `TJ` array each leave their number in
    /// place, the array rebuilt once.
    #[test]
    fn covers_across_a_tj_array_keep_their_places() {
        let mut content = tj(vec![
            Object::string_literal("Jane"),
            (-40).into(),
            Object::string_literal("Roe"),
        ]);
        let cover = |start, end, number| Cut {
            bytes: start..end,
            cover: Some(Covering {
                number,
                color: Color::BLACK,
            }),
        };
        let address = |item| Address {
            stream: StreamTarget::PageContent,
            at: OperandAt { op: 0, operand: 0 },
            item: Some(item),
        };
        let sites = BTreeMap::from([
            (address(0), vec![cover(1, 2, -500.0)]),
            (address(2), vec![cover(0, 1, -700.0)]),
        ]);
        covered(&mut content, &sites);
        assert_eq!(
            tj_array(&content),
            [
                Object::string_literal("J"),
                Object::Real(-500.0),
                Object::string_literal("ne"),
                Object::Integer(-40),
                Object::Real(-700.0),
                Object::string_literal("oe"),
            ]
        );
    }

    /// Covers in one `TJ` array reached as two streams (a page's content, and
    /// a form drawing that same stream) rebuild the array once, each string
    /// covered at its own index.
    #[test]
    fn covers_in_one_array_reached_as_two_streams_rebuild_it_once() {
        let mut content = tj(vec![
            Object::string_literal("Jane"),
            (-40).into(),
            Object::string_literal("Roe"),
        ]);
        let cover = |start, end, number| Cut {
            bytes: start..end,
            cover: Some(Covering {
                number,
                color: Color::BLACK,
            }),
        };
        let address = |stream, item| Address {
            stream,
            at: OperandAt { op: 0, operand: 0 },
            item: Some(item),
        };
        let sites = BTreeMap::from([
            (
                address(StreamTarget::PageContent, 0),
                vec![cover(1, 2, -500.0)],
            ),
            (
                address(StreamTarget::XObject((7, 0)), 2),
                vec![cover(0, 1, -700.0)],
            ),
        ]);
        covered(&mut content, &sites);
        assert_eq!(
            tj_array(&content),
            [
                Object::string_literal("J"),
                Object::Real(-500.0),
                Object::string_literal("ne"),
                Object::Integer(-40),
                Object::Real(-700.0),
                Object::string_literal("oe"),
            ]
        );
    }

    /// A deletion that leaves a string's last glyph keeps the kerns after it:
    /// they set that surviving glyph apart from the next.
    #[test]
    fn a_partial_deletion_leaves_the_kerns() {
        // [(Secret) -40 (Agent)] — delete "Sec" (bytes 0..3 of item 0).
        let mut content = tj(vec![
            Object::string_literal("Secret"),
            (-40).into(),
            Object::string_literal("Agent"),
        ]);
        let to_delete = deletions([(0, vec![(0, 3)])]);
        apply_deletions(&mut content, &to_delete, &Spacing::new()).unwrap();

        let arr = tj_array(&content);
        assert_eq!(arr[0], Object::string_literal("ret"), "survivors mangled");
        assert_eq!(arr[1], Object::Integer(-40), "kern wrongly zeroed");
        assert_eq!(arr[2], Object::string_literal("Agent"));
    }

    /// A kern between two strings that each lost the glyph beside it is the
    /// deleted pair's, so it is zeroed though neither string is emptied.
    #[test]
    fn a_kern_between_deleted_glyphs_is_zeroed() {
        // [(Mr. Ja) -12 (ne Roe)]: delete "Jane", bytes 4..6 and 0..2.
        let mut content = tj(vec![
            Object::string_literal("Mr. Ja"),
            (-12).into(),
            Object::string_literal("ne Roe"),
        ]);
        let to_delete = deletions([(0, vec![(4, 6)]), (2, vec![(0, 2)])]);
        apply_deletions(&mut content, &to_delete, &Spacing::new()).unwrap();

        let arr = tj_array(&content);
        assert_eq!(arr[0], Object::string_literal("Mr. "));
        assert_eq!(arr[1], Object::Integer(0), "the a/n kern survived");
        assert_eq!(arr[2], Object::string_literal(" Roe"));
    }

    /// An empty string between a deleted glyph and a kern doesn't shield the
    /// kern: zeroing passes over it to the next string that draws a glyph.
    #[test]
    fn zeroing_passes_over_empty_strings() {
        // [(Mr. Jane) () -12 ( Doe)]: delete "Jane", bytes 4..8.
        let mut content = tj(vec![
            Object::string_literal("Mr. Jane"),
            Object::string_literal(""),
            (-12).into(),
            Object::string_literal(" Doe"),
        ]);
        apply_deletions(
            &mut content,
            &deletions([(0, vec![(4, 8)])]),
            &Spacing::new(),
        )
        .unwrap();
        let arr = tj_array(&content);
        assert_eq!(
            arr[2],
            Object::Integer(0),
            "the kern past the empty string survived"
        );
        assert_eq!(arr[3], Object::string_literal(" Doe"));
    }

    /// Deleting every glyph of a long `TJ` array zeroes every kern, each
    /// element visited a fixed number of times rather than once per string.
    #[test]
    fn deleting_a_whole_long_array_is_linear() {
        let count = 100_000;
        let mut elements = Vec::with_capacity(2 * count);
        for _ in 0..count {
            elements.push(Object::string_literal("A"));
            elements.push(1.into());
        }
        let mut content = tj(elements);
        let to_delete = deletions((0..count).map(|item| (2 * item, vec![(0, 1)])));
        apply_deletions(&mut content, &to_delete, &Spacing::new()).unwrap();
        assert!(
            tj_array(&content)
                .iter()
                .all(|item| matches!(item, Object::Integer(0))
                    || matches!(item, Object::String(b, _) if b.is_empty()))
        );
    }

    /// Zeroing stops at the neighbouring string: a kern next to a different,
    /// still-populated string is not zeroed.
    #[test]
    fn zeroing_stops_at_the_next_string() {
        // [(a) 5 (bb) 9 (c)] — empty the middle "bb"; the 5 and 9 flank it and
        // are zeroed, but nothing beyond the flanking strings is touched.
        let mut content = tj(vec![
            Object::string_literal("a"),
            5.into(),
            Object::string_literal("bb"),
            9.into(),
            Object::string_literal("c"),
        ]);
        let to_delete = deletions([(2, vec![(0, 2)])]);
        apply_deletions(&mut content, &to_delete, &Spacing::new()).unwrap();

        let arr = tj_array(&content);
        assert_eq!(arr[0], Object::string_literal("a"));
        assert_eq!(arr[1], Object::Integer(0));
        assert_eq!(arr[3], Object::Integer(0));
        assert_eq!(arr[4], Object::string_literal("c"));
    }
}
