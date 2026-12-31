//! Text-space geometry: the matrices and text state a content walk tracks.
//!
//! From them the walk reconstructs where each glyph lands on the page, so
//! inter-word spacing can be recovered.
//!
//! A PDF content stream does not store spaces between words — it positions
//! glyphs with matrices and advances. Word gaps are *implicit* in those
//! positions: a producer may draw `(Hello) Tj` then jump the pen and draw
//! `(world) Tj` with no space character between them. To recover the logical
//! text a caller runs detection over, the walk replays the same positioning the
//! viewer does: it tracks the text matrix, advances the pen by each glyph's
//! width, and — when the next glyph starts further along than its predecessor's
//! advance accounts for — reads the gap as a space.
//!
//! The vocabulary follows the PDF specification (9.4): a [`Matrix`] places text
//! space on the page; [`TextState`] is the parametric text state the `q`/`Q`
//! graphics-state stack saves; the text matrix and line matrix are *not* part
//! of that state (they reset at `BT` and are set by the text-positioning
//! operators), so [`Cursor`] holds them separately.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::iter;

use super::run::Pen;
use crate::pdf::Block;
use crate::pdf::reader::{Matrix, Point, Vector};

/// The parametric text state (9.3) the `q`/`Q` stack saves and restores. The
/// text matrix and line matrix are deliberately absent: the spec makes them
/// reset at `BT`, not part of the saved graphics state.
#[derive(Debug, Clone, Copy)]
pub(super) struct TextState {
    /// Font size set by `Tf` (text-space units). Zero until the first `Tf`.
    pub(super) font_size: f64,
    /// Character spacing `Tc` (unscaled text-space units), added after each
    /// glyph.
    pub(super) char_spacing: f64,
    /// Word spacing `Tw` (unscaled text-space units), added after each
    /// single-byte space (code 32) — never for multi-byte composite-font codes,
    /// per spec.
    pub(super) word_spacing: f64,
    /// Horizontal scaling `Tz`, as a fraction (`Tz / 100`).
    pub(super) h_scale: f64,
    /// Text leading `TL` (text-space units): the line-to-line advance `T*`
    /// uses.
    pub(super) leading: f64,
    /// Text rise `Ts` (text-space units): how far glyphs are drawn above the
    /// baseline, which raises their boxes but not the pen.
    pub(super) rise: f64,
    /// The current transformation matrix (from `cm`), mapping text/user space
    /// to device space. Combined with the text matrix to place a glyph on the
    /// page.
    pub(super) ctm: Matrix,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            font_size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            h_scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            ctm: Matrix::IDENTITY,
        }
    }
}

/// The text matrix `Tm` and text line matrix `Tlm` (9.4.2). Both reset to the
/// identity at `BT`; the positioning operators move them, and each shown glyph
/// advances `Tm`. Each setting of the line matrix starts a line, numbered by
/// the caller, and so does a change of the CTM between glyphs: a line is drawn
/// at one scale.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cursor {
    tm: Matrix,
    tlm: Matrix,
    line: u64,
    carried: Option<u64>,
}

impl Cursor {
    /// A cursor at the text-object origin, as `BT` establishes, starting line
    /// `line`.
    pub(super) fn new(line: u64) -> Self {
        Self {
            tm: Matrix::IDENTITY,
            tlm: Matrix::IDENTITY,
            line,
            carried: None,
        }
    }

    /// The line the cursor places glyphs on.
    pub(super) fn line(&self) -> u64 {
        self.line
    }

    /// The line whose text matrix the line the cursor places glyphs on
    /// carries on with, if it was [broken] from it rather than set.
    ///
    /// [broken]: Self::break_line
    pub(super) fn carried(&self) -> Option<u64> {
        self.carried
    }

    /// Start line `line` where the text matrix is, as a change of the CTM
    /// between glyphs scales the text after it apart from the text before it.
    pub(super) fn break_line(&mut self, line: u64) {
        self.carried = Some(self.line);
        self.line = line;
    }

    /// `Tm a b c d e f`: set both the text and line matrix absolutely, starting
    /// line `line`.
    pub(super) fn set_matrix(&mut self, m: Matrix, line: u64) {
        self.tm = m;
        self.tlm = m;
        self.line = line;
        self.carried = None;
    }

    /// `Td tx ty`: move to the start of the next line, offset by `(tx, ty)`
    /// from the current line's start, starting line `line`.
    pub(super) fn next_line_offset(&mut self, tx: f64, ty: f64, line: u64) {
        self.tlm = Matrix::translation(tx, ty).then(self.tlm);
        self.tm = self.tlm;
        self.line = line;
        self.carried = None;
    }

    /// Advance the text matrix by a horizontal displacement `tx` (text-space
    /// units, already scaled), as a shown glyph or a `TJ` kern does.
    pub(super) fn advance(&mut self, tx: f64) {
        self.tm = Matrix::translation(tx, 0.0).then(self.tm);
    }

    /// The text-to-device transform at the pen: the text matrix, then `ctm`.
    /// Its origin is where the next glyph would be drawn: its x locates a
    /// horizontal gap, its y a line change.
    pub(super) fn transform(&self, ctm: Matrix) -> Matrix {
        self.tm.then(ctm)
    }

    /// The writing-direction unit vector in device space and its scale: the
    /// x-basis of the text-to-device transform (`tm·ctm`), normalized, plus its
    /// pre-normalized length (how much one text-space unit scales on the page).
    /// This is the direction a glyph advance moves the pen, so comparing device
    /// deltas along it handles rotated/sheared text, not just upright. A
    /// degenerate basis falls back to the x-axis so a caller never divides by
    /// zero.
    pub(super) fn writing_axis(&self, ctm: Matrix) -> (Vector, f64) {
        let along = self.tm.then(ctm).vector(Vector::new(1.0, 0.0));
        let len = along.length();
        if len <= f64::MIN_POSITIVE {
            (Vector::new(1.0, 0.0), 0.0)
        } else {
            (Vector::new(along.x / len, along.y / len), len)
        }
    }
}

/// The move from where one shown glyph left the pen to where the next is drawn,
/// read from realized geometry: whether a synthetic space belongs between them,
/// and where the second lands from the first.
///
/// The space rule is the one a faithful extractor uses: compare where the next
/// glyph actually starts to where the previous glyph's advance left the pen. A
/// forward jump wider than a fraction of the font size is a word gap; a
/// baseline change is a line break (also a word boundary). The fraction is
/// deliberately generous — a true word space advances by the space glyph's
/// width (commonly ~0.25 em), and intra-word kerning is far smaller — so
/// ordinary kerning never reads as a space while a real gap always does.
///
/// The move is split into its component *along* the writing direction
/// (forward advance) and *perpendicular* to it (a baseline change). Projecting
/// onto the axis — rather than comparing raw x/y — makes this correct for
/// rotated and vertical text, not just upright.
#[derive(Debug, Clone, Copy)]
pub(super) struct Gap {
    along: f64,
    perp: f64,
    /// How far back of the pen the text before it last drew, past the spaces
    /// it ends with: text overlapping those overlaps nothing drawn.
    blank: f64,
}

impl Gap {
    /// How far apart, as a fraction of the (scaled) font size, two lines may
    /// start and still line up: a producer places a column's lines at one
    /// position it computes, so they match far more closely than glyphs that
    /// merely flow, and seldom by chance.
    const ALIGN_EM: f64 = 0.001;
    /// How far, as a fraction of the (scaled) font size, a glyph may land from
    /// where running text would put it and still be put there: rounding in
    /// what a producer writes, far below any gap it lays out.
    const FLOW_EM: f64 = 0.005;
    /// The space threshold as a fraction of the (scaled) font size. A forward
    /// horizontal gap at or above this reads as a word space, and a
    /// perpendicular one beyond it as a new line.
    const SPACE_EM: f64 = 0.2;
    /// The widest gap, as a fraction of the (scaled) font size, that spacing
    /// applied alike along a line leaves: word spacing and justification
    /// stretch a word space to ~0.6 em at most.
    const STRETCH_EM: f64 = 1.0;

    /// The move from where the previous glyph left the pen (`pen`) to this
    /// glyph's origin (`next`), against the writing-direction unit vector
    /// `axis`, all in device space.
    pub(super) fn between(pen: Pen, next: Point, axis: Vector) -> Self {
        let moved = next - pen.at;
        Self {
            along: moved.dot(axis),
            perp: moved.dot(Vector::new(-axis.y, axis.x)),
            blank: (pen.at - pen.ink).dot(axis).max(0.0),
        }
    }

    /// How far back of the pen, at `em`, a glyph may start and still not draw
    /// over the text before it: [`SPACE_EM`] of `em`, as glyphs placed apart
    /// may overlap by rounding, beyond the spaces that text ends with, up to
    /// [`STRETCH_EM`] of them, as wide as spacing stretches a space.
    ///
    /// [`SPACE_EM`]: Self::SPACE_EM
    /// [`STRETCH_EM`]: Self::STRETCH_EM
    fn overlap(self, em: f64) -> f64 {
        em * Self::SPACE_EM + self.blank.min(em * Self::STRETCH_EM)
    }

    /// Whether a space belongs before the glyph, at the scaled font size `em`
    /// in device units: a perpendicular shift beyond [`SPACE_EM`] of `em` is a
    /// new line, and otherwise a forward advance of at least that is a word
    /// space.
    ///
    /// [`SPACE_EM`]: Self::SPACE_EM
    pub(super) fn is_space(self, em: f64) -> bool {
        let threshold = em * Self::SPACE_EM;
        self.perp.abs() > threshold || self.along >= threshold
    }

    /// Whether the glyph runs on from the text before it with no space
    /// between them, at the scaled font size `em` in device units: that text
    /// ends with a glyph that drew more than a space, and the glyph is no word
    /// space past it, as [`is_space`] judges one.
    ///
    /// [`is_space`]: Self::is_space
    pub(super) fn touches(self, em: f64) -> bool {
        self.blank == 0.0 && !self.is_space(em)
    }

    /// Whether the glyph is drawn where running text puts it after the
    /// previous one, at the scaled font size `em` in device units: on its
    /// baseline, where it left the pen or one of `spaces` (a space's advance,
    /// in device units) on, the space drawn or left out, each to within
    /// [`FLOW_EM`] of `em`.
    ///
    /// [`FLOW_EM`]: Self::FLOW_EM
    pub(super) fn is_flush(self, em: f64, spaces: &[f64]) -> bool {
        let tolerance = em * Self::FLOW_EM;
        self.on_baseline(em)
            && iter::once(0.0)
                .chain(spaces.iter().copied())
                .any(|at| (self.along - at).abs() <= tolerance)
    }

    /// Whether the glyph is on the previous one's baseline, to within
    /// [`FLOW_EM`] of `em`.
    ///
    /// [`FLOW_EM`]: Self::FLOW_EM
    fn on_baseline(self, em: f64) -> bool {
        self.perp.abs() <= em * Self::FLOW_EM
    }

    /// Whether the gap is too narrow for the reading text to put a space in,
    /// less than [`SPACE_EM`] of `em`, and starts no further back than it
    /// may [overlap] the text before it.
    ///
    /// [`SPACE_EM`]: Self::SPACE_EM
    /// [overlap]: Self::overlap
    fn abuts(self, em: f64) -> bool {
        self.along > -self.overlap(em) && self.along < em * Self::SPACE_EM
    }

    /// Whether the gap is one spacing applied alike along a line could leave:
    /// from as far back as it may [overlap] the text before it, to
    /// [`STRETCH_EM`] of `em` on.
    ///
    /// [`STRETCH_EM`]: Self::STRETCH_EM
    /// [overlap]: Self::overlap
    fn stretches(self, em: f64) -> bool {
        self.along > -self.overlap(em) && self.along < em * Self::STRETCH_EM
    }
}

/// A writing direction, rounded so lines drawn alike share it.
type Direction = (i64, i64);

/// Where a line ends in [`Baselines`]: its direction, how far across it and
/// along it the pen is, in keys, and the line.
type EndKey = (Direction, i64, i64, u64);

/// Where each line drawing a glyph ends so far, by its baseline, for a line
/// starting on that baseline to be judged against the text before it there,
/// whatever was drawn elsewhere in between.
///
/// Each end is keyed by its direction, how far across that direction and how
/// far along it the pen is, in thousandths of a device unit, and its line, so
/// the ends on a baseline, and the one nearest before a point on it, are
/// found by range, not by a scan of the page.
#[derive(Debug, Default)]
pub(super) struct Baselines {
    ends: BTreeMap<EndKey, Pen>,
    /// Each line's direction, as it started, and its key in `ends`, once it
    /// has one.
    lines: HashMap<u64, (Vector, Option<EndKey>)>,
}

impl Baselines {
    /// How many keys a device unit is cut into.
    const RESOLUTION: f64 = 1000.0;

    /// The line ending nearest before `origin` on its baseline along `axis`,
    /// at the scaled font size `em`, and where it left the pen: on that
    /// baseline to within [`Gap::SPACE_EM`] of `em`, as the reading text keeps
    /// text on one line however a producer rounds where it places it, and
    /// drawn no further on than as much past `origin`, as text running on may
    /// overlap the text before it by as much, and over any spaces it ends
    /// with, up to [`Gap::STRETCH_EM`] of them.
    pub(super) fn before(&self, origin: Point, axis: Vector, em: f64) -> Option<(u64, Pen)> {
        let (direction, along, across) = placed(origin, axis);
        let tolerance = em * Gap::SPACE_EM;
        let (low, high) = (key(across - tolerance), key(across + tolerance));
        let reach = along + em * Gap::SPACE_EM;
        // The furthest on a line may end and its ink still be in reach: a
        // space is never wider than spacing stretches one.
        let far = key(reach + em * Gap::STRETCH_EM);
        let mut nearest: Option<(i64, u64, Pen)> = None;
        let mut from = low;
        // Each distinct baseline key within the tolerance, the end on it
        // nearest before `origin`.
        while from <= high {
            let Some((&(_, at, _, _), _)) = self
                .ends
                .range((direction, from, i64::MIN, 0)..=(direction, high, i64::MAX, u64::MAX))
                .next()
            else {
                break;
            };
            let end = self
                .ends
                .range((direction, at, i64::MIN, 0)..=(direction, at, far, u64::MAX))
                .rev()
                .find(|(_, pen)| placed(pen.ink, axis).1 <= reach);
            if let Some((&(_, _, along, line), &pen)) = end
                && nearest.is_none_or(|(best, ..)| along > best)
            {
                nearest = Some((along, line, pen));
            }
            let Some(next) = at.checked_add(1) else {
                break;
            };
            from = next;
        }
        nearest.map(|(_, line, pen)| (line, pen))
    }

    /// Where `line` left the pen last, if it drew a glyph.
    fn last(&self, line: u64) -> Option<Pen> {
        let (_, at) = self.lines.get(&line)?;
        self.ends.get(at.as_ref()?).copied()
    }

    /// Record that `line` starts, drawn along `axis`.
    pub(super) fn start(&mut self, line: u64, axis: Vector) {
        self.lines.insert(line, (axis, None));
    }

    /// Record that `line` has left the pen at `pen`.
    pub(super) fn end(&mut self, line: u64, pen: Pen) {
        let Some((axis, key_of)) = self.lines.get_mut(&line) else {
            return;
        };
        let (direction, along, across) = placed(pen.at, *axis);
        let at = (direction, key(across), key(along), line);
        if let Some(old) = key_of.replace(at) {
            self.ends.remove(&old);
        }
        self.ends.insert(at, pen);
    }
}

/// The direction of `axis`, rounded so lines drawn alike share it, and how far
/// along and across it `point` is.
fn placed(point: Point, axis: Vector) -> (Direction, f64, f64) {
    let at = Vector::new(point.x, point.y);
    let direction = ((axis.x * 1e6).round() as i64, (axis.y * 1e6).round() as i64);
    let across = Vector::new(-axis.y, axis.x);
    (direction, at.dot(axis), at.dot(across))
}

/// `distance`, in device units, as a key of [`Baselines`].
fn key(distance: f64) -> i64 {
    (distance * Baselines::RESOLUTION).round() as i64
}

/// What a tagged document says of a line and the text drawn before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tagged {
    /// Both are in one block: the line runs on in it.
    Along,
    /// They are in different blocks, one of them a table cell, or within one:
    /// the line is the cell's, placed by the table.
    Apart,
}

impl Tagged {
    /// What the blocks `before` and `after`, of the text before a line and the
    /// line, say of it: nothing when they are different blocks outside any
    /// table.
    pub(super) fn between(before: Block, after: Block) -> Option<Self> {
        if before == after {
            Some(Self::Along)
        } else if before.cell || after.cell {
            Some(Self::Apart)
        } else {
            None
        }
    }
}

/// Where a line starts, as its first glyph is drawn, for [`continuing`] to
/// read.
#[derive(Debug, Clone, Copy)]
pub(super) struct RunStart {
    pub(super) line: u64,
    /// The line it is judged against: the one ending nearest before it on its
    /// baseline, if one does.
    pub(super) after: Option<u64>,
    /// Where its first glyph is drawn, in device space.
    pub(super) origin: Point,
    /// The writing direction there: a unit vector in device space.
    pub(super) axis: Vector,
    /// The scaled font size there, in device units.
    pub(super) em: f64,
    /// The move from where [`after`] left the pen; `None` where no line ends
    /// before it on its baseline.
    ///
    /// [`after`]: Self::after
    pub(super) gap: Option<Gap>,
    /// Whether it is drawn [flush] after the text before it.
    ///
    /// [flush]: Gap::is_flush
    pub(super) flush: bool,
    /// What the document's tags say of it and the text before it, if they
    /// say anything.
    pub(super) tagged: Option<Tagged>,
}

impl RunStart {
    /// Whether it may run on from the text before it, on whose baseline it
    /// starts: as the tags say, or, where they say nothing, [flush] after it or
    /// no further on than spacing [stretches] a word space.
    ///
    /// [flush]: Gap::is_flush
    /// [stretches]: Gap::stretches
    fn runs_on(&self) -> bool {
        let Some(gap) = self.gap else {
            return false;
        };
        match self.tagged {
            Some(tagged) => tagged == Tagged::Along,
            None => self.flush || gap.stretches(self.em),
        }
    }

    /// Its direction, rounded so lines drawn alike share it, and how far along
    /// and across that direction it starts.
    fn placed(&self) -> (Direction, f64, f64) {
        placed(self.origin, self.axis)
    }
}

/// The lines of `starts`, given in the order they are drawn, that continue the
/// text before them: running text, which a deletion before them on their line
/// closes up into, rather than a table cell, column or tab stop, placed by the
/// layout whatever the text before it.
///
/// A line can only run on from the text before it when it starts on that
/// text's baseline. Where the document's tags place both in one block, it
/// does; where they place them in different blocks, one a table cell, it
/// doesn't. Otherwise it does when it starts no further on than spacing
/// stretches a word space.
///
/// Yet a line that starts where a line on another baseline starts, to within
/// [`Gap::ALIGN_EM`] of the font size, is a column's, and doesn't continue,
/// when that other line shows a layout placed it: it starts further from the
/// text before it on its baseline than spacing stretches a word space, as a
/// table's cells do after the shorter cells before them. A line that doesn't
/// flow itself is a column's too where it lines up with a line that starts a
/// baseline. A line flows when it is [flush] after the text before it, or
/// [abuts] it, too near for a space between, or starts after a gap another
/// line on its baseline starts after too, as word and letter spacing and
/// justification space a line alike, or is tagged in the block of that text.
/// Running text crosses where other words and lines start by chance, the more
/// so where a producer rounds what it places to a grid, and where a margin or
/// indent is.
///
/// Each baseline's gaps, and the lines that don't flow, are sorted once, so
/// each line is checked against those near it, not every line.
///
/// [abuts]: Gap::abuts
/// [flush]: Gap::is_flush
pub(super) fn continuing(starts: &[RunStart]) -> Vec<u64> {
    let mut flowing = vec![false; starts.len()];
    // Each run of lines along one baseline: a line on the baseline of the one
    // it is judged against joins its run.
    let mut runs: Vec<Vec<usize>> = Vec::new();
    let mut run_of: HashMap<u64, usize> = HashMap::new();
    for (i, start) in starts.iter().enumerate() {
        let joined = start
            .after
            .filter(|_| start.gap.is_some())
            .and_then(|after| run_of.get(&after).copied());
        let run = joined.unwrap_or_else(|| {
            runs.push(Vec::new());
            runs.len() - 1
        });
        runs[run].push(i);
        run_of.insert(start.line, run);
    }
    for run in &runs {
        spaced_alike(starts, run, &mut flowing);
    }
    for (start, flowing) in starts.iter().zip(&mut flowing) {
        if let Some(tagged) = start.tagged {
            *flowing = tagged == Tagged::Along;
        }
    }
    // Where each line that doesn't flow starts, and whether it starts after
    // text on its baseline, and further on from it than a word space.
    let mut anchors: Vec<(Direction, f64, f64, Option<bool>)> = starts
        .iter()
        .zip(&flowing)
        .filter(|(_, flowing)| !**flowing)
        .map(|(start, _)| {
            let (direction, along, across) = start.placed();
            let wide = start.gap.map(|gap| !gap.stretches(start.em));
            (direction, along, across, wide)
        })
        .collect();
    anchors.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    starts
        .iter()
        .zip(&flowing)
        .filter(|&(start, &flowing)| {
            if !start.runs_on() {
                return false;
            }
            let (direction, along, across) = start.placed();
            let tolerance = start.em * Gap::ALIGN_EM;
            let from =
                anchors.partition_point(|&(d, a, ..)| (d, a) < (direction, along - tolerance));
            !anchors[from..]
                .iter()
                .take_while(|&&(d, a, ..)| d == direction && a <= along + tolerance)
                .any(|&(_, _, other, wide)| {
                    (other - across).abs() > start.em * Gap::SPACE_EM && wide.unwrap_or(!flowing)
                })
        })
        .map(|(start, _)| start.line)
        .collect()
}

/// Mark in `flowing` each line of `starts` that `run` indexes, lines along one
/// baseline each judged against one before it, in the order drawn, that flows
/// on from it: [flush] after it, or [abutting] it, or after a gap another line
/// of the run starts after too, to within [`Gap::FLOW_EM`] of the font size,
/// no wider than spacing applied alike leaves.
///
/// [abutting]: Gap::abuts
/// [flush]: Gap::is_flush
fn spaced_alike(starts: &[RunStart], run: &[usize], flowing: &mut [bool]) {
    // The gaps spacing could leave, sorted, so equal ones sit side by side.
    let mut gaps: Vec<(f64, usize)> = run
        .iter()
        .skip(1)
        .filter_map(|&i| {
            let start = &starts[i];
            let gap = start.gap?;
            gap.stretches(start.em).then_some((gap.along, i))
        })
        .collect();
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (k, &(along, i)) in gaps.iter().enumerate() {
        let tolerance = starts[i].em * Gap::FLOW_EM;
        let alike = |&&(other, _): &&(f64, usize)| (other - along).abs() <= tolerance;
        let before = gaps[..k].iter().next_back().filter(alike);
        let after = gaps[k + 1..].iter().next().filter(alike);
        flowing[i] = before.or(after).is_some();
    }
    for &i in run.iter().skip(1) {
        let start = &starts[i];
        flowing[i] |= start.flush || start.gap.is_some_and(|gap| gap.abuts(start.em));
    }
}

/// One run of text along a baseline for [`level`]: the line that starts it,
/// its direction, how far across that direction it is, where its first glyph
/// is drawn and its last ink ends along it, and its scaled font size.
struct Run {
    line: u64,
    direction: Direction,
    across: f64,
    start: f64,
    end: f64,
    em: f64,
}

/// How far apart, as a fraction of the (scaled) font size, two runs of text
/// may end and still end level: a producer justifying text ends its lines at
/// the margin it computes, though one hanging punctuation into it ends a
/// little past.
const LEVEL_EM: f64 = 0.05;

/// How far across, as a fraction of the (scaled) font size, a run of text is
/// near another: the lines of a paragraph either side of it, at about 1.2 em
/// apart, a few each way.
const NEAR_EM: f64 = 5.0;

/// How many runs near one must end level with it for it to end where a
/// layout put it, not where its text happens to: two, as the first line of a
/// justified paragraph has the two after it, while a ragged line seldom ends
/// level with two others by chance.
const LEVEL_RUNS: usize = 2;

/// The lines of `starts`, given in the order they are drawn, that start a run
/// of text ending level with the runs of at least [`LEVEL_RUNS`] other lines
/// near it, as justified and right-aligned text do: its last ink ends where
/// theirs does, to within [`LEVEL_EM`] of the font size, on baselines within
/// [`NEAR_EM`] of it whose runs overlap it. A run is a line and the lines of
/// `continuing` that run on from it, through `baselines`, where each left the
/// pen. Text closing up in such a run ends short of where the layout put it,
/// so its spacing stretches to end it there again.
///
/// The runs are sorted across their direction once, so each is checked
/// against those near it, not every run.
pub(super) fn level(
    starts: &[RunStart],
    continuing: &HashSet<u64>,
    baselines: &Baselines,
) -> BTreeSet<u64> {
    let mut runs: Vec<Run> = Vec::new();
    let mut run_of: HashMap<u64, usize> = HashMap::new();
    for start in starts {
        let joined = start
            .after
            .filter(|_| continuing.contains(&start.line))
            .and_then(|after| run_of.get(&after).copied());
        let (direction, along, across) = start.placed();
        let run = joined.unwrap_or_else(|| {
            runs.push(Run {
                line: start.line,
                direction,
                across,
                start: along,
                end: along,
                em: start.em,
            });
            runs.len() - 1
        });
        run_of.insert(start.line, run);
        if let Some(pen) = baselines.last(start.line) {
            let (_, end, _) = placed(pen.ink, start.axis);
            runs[run].end = runs[run].end.max(end);
        }
    }
    runs.sort_by(|a, b| {
        a.direction
            .cmp(&b.direction)
            .then(a.across.total_cmp(&b.across))
    });
    let mut level = BTreeSet::new();
    for run in &runs {
        let (near, same) = (run.em * NEAR_EM, run.em * Gap::SPACE_EM);
        // The runs near it on other baselines: those before its baseline,
        // then those after.
        let first = |across: f64| {
            runs.partition_point(|other| (other.direction, other.across) < (run.direction, across))
        };
        let past = |across: f64| {
            runs.partition_point(|other| (other.direction, other.across) <= (run.direction, across))
        };
        let below = first(run.across - near)..first(run.across - same);
        let above = past(run.across + same)..past(run.across + near);
        let alike = runs
            .get(below)
            .unwrap_or_default()
            .iter()
            .chain(runs.get(above).unwrap_or_default())
            .filter(|other| other.start < run.end && run.start < other.end)
            .filter(|other| (other.end - run.end).abs() <= run.em * LEVEL_EM)
            .take(LEVEL_RUNS)
            .count();
        if alike >= LEVEL_RUNS {
            level.insert(run.line);
        }
    }
    level
}
