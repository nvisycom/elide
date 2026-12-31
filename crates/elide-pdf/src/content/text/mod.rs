//! A PDF's text: each page decoded, and the glyphs of a detected span deleted.
//!
//! [`Text`] decodes every page into logical text plus the [`OffsetMap`] that
//! ties each character back to the glyph bytes that drew it, and
//! [`TextRedaction`] deletes the glyphs of a detected span through that map.
//!
//! The walker decodes a page's content and the forms and tiling patterns it
//! draws, through the fonts [`pdf::reader::font`] reads, into a [`TextBlock`].
//! An [`Address`] pins where a glyph's bytes live in a content stream, and an
//! [`OffsetMap`] of [`OffsetRun`]s ties decoded characters to the
//! [`GlyphBytes`] at those addresses. Deleting a glyph also scrubs its code
//! from its font's `/ToUnicode`, unless surviving text still draws it.
//!
//! [`pdf::reader::font`]: crate::pdf::reader::font

#[cfg(test)]
mod corpus;
mod read;
mod redact;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use elide_core::Result;
use elide_core::primitive::Color;
use lopdf::ObjectId;

use crate::pdf::reader::{GlyphRect, PageFrame, PageGeometry, Vector};
use crate::pdf::{Edit, Pdf, Read, Redact};

/// Every page's text, with the map from each character back to the glyph that
/// drew it and that glyph's box.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] or [`ErrorKind::ResourceLimit`] for a page
/// whose content cannot be read, and [`ErrorKind::Redaction`] for text that
/// cannot be located: a page that cannot be read is never treated as one with
/// nothing to redact.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
/// [`ErrorKind::ResourceLimit`]: elide_core::ErrorKind::ResourceLimit
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
pub(crate) struct Text;

impl Read for Text {
    type Output = Vec<TextBlock>;

    fn read(self, pdf: &Pdf) -> Result<Self::Output> {
        read::text_blocks(pdf)
    }
}

/// The glyphs of each detected span deleted, located through `blocks`, the
/// [`Text`] of the unedited `source`, and the codes they leave unused scrubbed
/// from their fonts' `/ToUnicode`.
///
/// A glyph is located by its byte range in the stream it was read from, so this
/// is the first change to every stream it rewrites: one an earlier redaction
/// changed is refused.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] if a detected glyph cannot be found, or its stream
/// changed since `source`, or [`ErrorKind::MalformedInput`] if a content stream
/// cannot be rewritten.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(crate) struct TextRedaction<'a> {
    pub(crate) source: &'a Pdf,
    pub(crate) blocks: &'a [TextBlock],
    pub(crate) detections: &'a [Detection],
}

impl Redact for TextRedaction<'_> {
    fn redact(self, edit: &mut Edit) -> Result<()> {
        if self.detections.is_empty() {
            return Ok(());
        }
        redact::delete(&self, edit)
    }
}

/// One page's recovered text, plus the correspondence back to the glyphs that
/// drew it.
///
/// `text` is the decoded page text a caller runs detection over (character
/// offsets); `offsets` maps a detected character range to the glyph bytes to
/// delete. `page_id` addresses the page object for content get/set, and `fonts`
/// carries the per-glyph font table the `/ToUnicode` scrub needs. Text drawn
/// through a `Do`-invoked Form XObject is included, so a detected span is
/// located and redactable wherever it was drawn.
#[derive(Debug, Clone)]
pub(crate) struct TextBlock {
    /// 1-based page number.
    pub(crate) page: u32,
    /// The page's indirect-object id, addressing the page object for content
    /// get/set (distinct from the 1-based `page` number).
    pub(crate) page_id: ObjectId,
    /// The decoded page text, in character order.
    pub(crate) text: String,
    /// The decoded-character-to-glyph-bytes correspondence for `text`.
    pub(crate) offsets: OffsetMap,
    /// Per-glyph device-space boxes (char range → box), in draw order, for
    /// resolving a detected char span to its rendered page rectangles.
    pub(crate) rects: Vec<GlyphRect>,
    /// The page's visible rectangle and rotation, for normalizing a device box
    /// to page fractions.
    pub(crate) frame: PageFrame,
    /// Every move of the pen as the page draws its text, in draw order: how far
    /// each glyph and `TJ` kern moved it, so a deletion can tell how far the
    /// text after it moves.
    pub(crate) steps: Vec<PenStep>,
    /// Where each line that draws a glyph starts, by its number: whether it
    /// continues the run of text before it, so text a deletion closes up
    /// carries on into it.
    pub(crate) starts: BTreeMap<u64, LineStart>,
    /// The lines that start a run of text, the line and those that
    /// [continue] it, ending level with the runs of other lines near it, as
    /// justified and right-aligned text does: text closing up in it ends
    /// short of where the layout put it, so its word spaces stretch to end it
    /// there again.
    ///
    /// [continue]: LineStart::continues
    pub(crate) level: BTreeSet<u64>,
    /// Each text object that draws glyphs in a clipping render mode, whose `ET`
    /// clips what follows to their outlines.
    pub(crate) clipping: Vec<ClippingText>,
    /// The fonts referenced by the glyphs in `offsets`, indexed by
    /// [`GlyphBytes::font`]; each carries the font's `/ToUnicode` CMap object
    /// id (when it has one) so a deleted glyph's code can be scrubbed from the
    /// right CMap even when a font name recurs across resource scopes.
    pub(crate) fonts: Vec<FontEntry>,
    /// Whether the page draws text whose glyphs can't be placed: in a font
    /// whose advances can't be known (one with no widths that names no standard
    /// face and embeds no program they are read from, or a Type3 font whose
    /// matrix can't be used), or written vertically, which is not laid out.
    /// Where its glyphs land, and so what they read as and where a deletion
    /// leaves a gap, isn't known, so such a page is redacted from its render
    /// instead.
    pub(crate) unplaced: bool,
}

impl TextBlock {
    /// The page's glyph boxes and frame.
    pub(crate) fn geometry(&self) -> PageGeometry<'_> {
        PageGeometry {
            rects: &self.rects,
            frame: &self.frame,
        }
    }

    /// Whether the page shows text: a glyph placed on it stands for a character
    /// that is not whitespace. Text located but placed nowhere (a pattern's
    /// that it never paints) shows nothing.
    #[cfg(any(feature = "render", test))]
    pub(crate) fn shows_text(&self) -> bool {
        let chars: Vec<char> = self.text.chars().collect();
        self.rects.iter().any(|glyph| {
            glyph.visible().is_some()
                && chars
                    .get(glyph.chars.clone())
                    .is_some_and(|shown| shown.iter().any(|c| !c.is_whitespace()))
        })
    }
}

/// A font referenced while walking content, resolved to its `/ToUnicode` CMap.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FontEntry {
    /// The font's `/ToUnicode` stream object id, or `None` when the font has no
    /// CMap (nothing to scrub).
    pub(crate) to_unicode: Option<ObjectId>,
}

/// A detected span to redact: a character range into a page's text.
///
/// The offsets are Unicode scalar (`char`) offsets into the page text, the same
/// text and unit that [`Text`] produces. One `Detection` type serves every
/// redaction path: the text-layer rewrite resolves the range to glyph bytes
/// through the page's [`OffsetMap`], and the raster path resolves the same
/// range to glyph pixel boxes. A caller never picks a coordinate unit per path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Detection {
    /// 1-based page number the span is on.
    pub(crate) page: u32,
    /// The character offsets into the page text the span covers.
    pub(crate) chars: Range<usize>,
    /// The color of the box the span is covered with in place, its glyphs'
    /// extent kept; `None` when it is removed.
    pub(crate) cover: Option<Color>,
}

impl Detection {
    /// A detection of the characters `chars` on `page`, removed.
    pub(crate) fn new(page: u32, chars: Range<usize>) -> Self {
        Self {
            page,
            chars,
            cover: None,
        }
    }

    /// The detection covered in place instead, under a box of `color`.
    pub(crate) fn covering(self, color: Color) -> Self {
        Self {
            cover: Some(color),
            ..self
        }
    }
}

/// Which content stream a glyph lives in: the page's own content, or the
/// content of a Form XObject the page (or another XObject) draws with `Do`.
///
/// A glyph's byte offsets are relative to the operand string within *this*
/// stream, and a deletion edits *this* stream. Distinguishing the streams lets
/// text drawn through a `Do`-invoked Form XObject be located and redacted like
/// page-level text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum StreamTarget {
    /// The page's concatenated content stream.
    PageContent,
    /// A Form XObject's content stream, addressed by its object id.
    XObject(ObjectId),
}

/// The address of the string that draws a glyph: which content stream, which
/// operation within it, which operand of that operation, and which string
/// *within* that operand (an element of a `TJ` array, or the whole `Tj`
/// string).
///
/// Ordered so it can key a `BTreeMap` of pending edits; the byte range within
/// the addressed string is carried separately (see [`OffsetRun`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Address {
    /// The stream the glyph's operator lives in.
    pub(crate) stream: StreamTarget,
    /// The operand within that stream that holds the string.
    pub(crate) at: OperandAt,
    /// Index of the string within a `TJ` array operand, or `None` for a plain
    /// `Tj`/`'`/`"` string operand.
    pub(crate) item: Option<usize>,
}

/// An operand of an operation, within one decoded content stream.
///
/// It names no [`StreamTarget`]: one stream object can be reached as more than
/// one (a page's content, and a form drawn on it), and its operands are the
/// same whichever reached them, so an edit to an operand is keyed by this
/// alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct OperandAt {
    /// Index of the operation within the decoded content stream.
    pub(crate) op: usize,
    /// Index of the operand within that operation.
    pub(crate) operand: usize,
}

/// One stretch of the decoded-to-glyph-bytes correspondence: a contiguous range
/// of decoded characters and the glyph bytes, at one [`Address`], that drew
/// them.
///
/// `chars` is the page-local decoded character range this run covers. `source`
/// is the [`GlyphBytes`] of the glyph that drew the characters, its byte range
/// within that address's string operand, or `None` for a synthetic gap (a word
/// space between runs, which no glyph drew and which a redaction leaves alone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OffsetRun {
    /// The page-local decoded character range this run covers.
    pub(crate) chars: Range<usize>,
    /// The glyph bytes that drew those characters, or `None` for a gap.
    pub(crate) source: Option<GlyphBytes>,
}

/// The glyph bytes that drew a run's characters: the string operand address,
/// the byte range within that operand's string, the code they spell, and the
/// font that drew it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GlyphBytes {
    /// Which stream/operation/operand/item the glyph's code lives in.
    pub(crate) address: Address,
    /// Where the glyph's code is within that string operand.
    pub(crate) bytes: Range<usize>,
    /// The glyph's code: its bytes, big-endian.
    pub(crate) code: u32,
    /// Index into the block's font table of the font that drew the glyph, so
    /// its code can be scrubbed from that font's `/ToUnicode` CMap.
    pub(crate) font: u16,
}

/// Where a glyph's code is: the string that holds it, and its first byte there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct GlyphSite {
    pub(crate) address: Address,
    pub(crate) byte_start: usize,
}

/// A text object that draws glyphs in a clipping render mode (4 to 7, 9.3.6):
/// its `ET` clips what follows to their outlines.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClippingText {
    /// The content stream the text object is in.
    pub(crate) stream: StreamTarget,
    /// The index of its `ET` among the stream's operations.
    pub(crate) end: usize,
    /// The glyphs it clips to.
    pub(crate) glyphs: Vec<GlyphBytes>,
}

/// One move of the pen as a page draws its text: a glyph's advance or a `TJ`
/// kern, on its line, and how far it moved the pen along the line in text
/// space.
///
/// A line is a run of glyphs placed from one setting of the line matrix (`BT`,
/// `Td`, `TD`, `T*`, `Tm`, `'`, `"`), numbered uniquely across the page and the
/// forms it draws: a glyph deleted from a line moves only what the same line
/// shows after it, by its advance in text space, whatever transform each later
/// glyph is drawn under.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PenStep {
    pub(crate) line: u64,
    pub(crate) mover: Mover,
    pub(crate) advance: f64,
    /// The font size times the horizontal scaling it is drawn with, which
    /// scales a `TJ` number there: `Tfs × Th`.
    pub(crate) scale: f64,
}

/// Where a line starts, as its first glyph is drawn.
///
/// A line [`continues`] the line [`after`] it, the one ending nearest before
/// it on its baseline, when it is running text after it: in the paragraph the
/// document's tags place that line in, or, untagged, no further on than
/// spacing stretches a word space, and starting nowhere a column's lines
/// start. Text a deletion closes up on that line moves it back too, up to the
/// first line that doesn't continue: a table cell, column or tab stop is
/// placed by the layout, not by the text before it. Text drawn elsewhere in
/// between, on another baseline or in a form, breaks no run.
///
/// [`after`]: Self::after
///
/// [`continues`]: Self::continues
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineStart {
    /// Whether the line continues the line [`after`] it.
    ///
    /// [`after`]: Self::after
    pub(crate) continues: bool,
    /// The line it is judged against, and continues if it [continues]: the
    /// one ending nearest before it on its baseline, if one does, whatever was
    /// drawn elsewhere in between.
    ///
    /// [continues]: Self::continues
    pub(crate) after: Option<u64>,
    /// The line whose text matrix it carries on with, where the CTM changed
    /// between them, as ISO 32000-2 allows only outside a text object but
    /// readers draw within one: what closes up on that line moves this one
    /// too, through its own transform.
    pub(crate) carried: Option<u64>,
    /// One unit along the line in text space, in device space: the x-basis of
    /// the text matrix and CTM it is drawn with.
    pub(crate) basis: Vector,
    /// The font size times the horizontal scaling its first glyph is drawn
    /// with, which scales a `TJ` number before it: `Tfs × Th`.
    pub(crate) scale: f64,
    /// How far along the line, in its text space, its first glyph is drawn
    /// past where the line [`after`] left the pen: the gap a space between
    /// them is, when one is read there; 0 where it is after none.
    ///
    /// [`after`]: Self::after
    pub(crate) gap: f64,
    /// Whether its first glyph runs on from the line [`after`] with no space
    /// between them, drawn or read: that line ends with a glyph that drew
    /// more than a space, and what lies between them is a kern.
    ///
    /// [`after`]: Self::after
    pub(crate) touches: bool,
}

/// What moved the pen in a [`PenStep`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Mover {
    /// The glyph whose code is at `glyph`, drawing the page's characters
    /// `chars` (none for a glyph that reads as nothing), and the `TJ` number
    /// that moves the pen as this drawing of it does, the number that, put in
    /// its place, leaves the text after it where it was: `None` at font size 0,
    /// where no number does. `width` is how far its own width moves the pen
    /// along the line in text space, short of the spacing `Tc` and `Tw` add,
    /// so where its ink ends.
    Glyph {
        glyph: GlyphBytes,
        chars: Range<usize>,
        number: Option<f64>,
        width: f64,
    },
    /// The `TJ` kern at this address.
    Kern(Address),
}

impl GlyphBytes {
    /// Where the glyph's code is.
    pub(crate) fn site(&self) -> GlyphSite {
        GlyphSite {
            address: self.address,
            byte_start: self.bytes.start,
        }
    }
}

/// The decoded-text-to-glyph-bytes correspondence for one page, as a list of
/// [`runs`] contiguous in the decoded-character dimension.
///
/// [`glyph_bytes`] maps a detected character range to the [`GlyphBytes`] it
/// must delete, from which the redactor groups byte ranges by [`Address`] and
/// collects the glyph codes to scrub from `/ToUnicode`. A glyph whose one code
/// drew several characters (a ligature) appears in several runs sharing the
/// same [`GlyphBytes`], so callers coalesce by address + byte range.
///
/// [`runs`]: OffsetRun
/// [`glyph_bytes`]: Self::glyph_bytes
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OffsetMap {
    runs: Vec<OffsetRun>,
}

impl OffsetMap {
    /// Build a map from an explicit list of runs.
    pub(crate) fn new(runs: Vec<OffsetRun>) -> Self {
        Self { runs }
    }

    /// The map's runs, in decoded-character order.
    pub(crate) fn runs(&self) -> &[OffsetRun] {
        &self.runs
    }

    /// The glyph bytes drawing the characters in `chars`, in decoded order.
    ///
    /// Yields one [`GlyphBytes`] per glyph the range covers; gaps contribute
    /// nothing. A ligature glyph spanning several characters yields its shared
    /// [`GlyphBytes`] once per covered character, callers coalesce by address +
    /// byte range (a byte span drained twice would corrupt the string).
    pub(crate) fn glyph_bytes(&self, chars: Range<usize>) -> impl Iterator<Item = GlyphBytes> + '_ {
        self.glyphs(chars).map(|(_, glyph)| glyph)
    }

    /// As [`glyph_bytes`], each glyph with every character it draws, past
    /// `chars` too.
    ///
    /// [`glyph_bytes`]: Self::glyph_bytes
    pub(crate) fn glyphs(
        &self,
        chars: Range<usize>,
    ) -> impl Iterator<Item = (Range<usize>, GlyphBytes)> + '_ {
        // The runs are sorted and apart, each at least one character long, so
        // the first overlapping `chars` is found by search, not by a scan of
        // the page for every detection on it.
        let first = self
            .runs
            .partition_point(|run| run.chars.end <= chars.start);
        self.runs[first..]
            .iter()
            .take_while(move |run| chars.start < chars.end && run.chars.start < chars.end)
            .filter_map(|run| Some((run.chars.clone(), run.source.clone()?)))
    }
}

#[cfg(test)]
mod tests;
