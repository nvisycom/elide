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
//! [`rebuild`]: crate::sanitize

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::ops::Range;

use elide_core::primitive::Color;
use elide_core::{Error, Result};
use foldhash::fast::RandomState;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat, dictionary};

#[cfg(doc)]
use super::OffsetMap;
use super::{
    Address, Detection, GlyphBytes, GlyphSite, Mover, OperandAt, StreamTarget, TextBlock,
    TextRedaction,
};
use crate::pdf::Edit;
use crate::pdf::reader::{
    DeviceRect, DocumentExt, GlyphRect, PageGeometry, StreamExt, parse_content,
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

/// The covers one string takes back.
struct StringCovers {
    address: Address,
    covers: Vec<Cover>,
}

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
    let to_delete = deletions(pristine, redaction.blocks, redaction.detections)?;
    let deleting = Deleting {
        pristine,
        blocks: redaction.blocks,
        deleted: located_set(&to_delete, |_| true),
        to_delete,
    };
    let (deleted, surviving) = deleting.codes()?;
    let doc = edit.doc_mut();
    let emptied = deleting.emptied_clips()?;
    let zeroed = deleting.rewrite(doc, &emptied)?;
    deleting.draw_covers(doc, &zeroed)?;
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
}

/// The glyphs a deletion marks: those covered, with their color, and those
/// removed outright.
struct Marks {
    covered: HashMap<Located, Color>,
    removed: HashSet<Located>,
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
    /// bytes, with every deletion in it and an empty clip after each `ET`
    /// `emptied` names, and return the kerns zeroed.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Redaction`] for a stream changed since it was read; as
    /// [`apply_deletions`]; and [`ErrorKind::MalformedInput`] if one can't be
    /// decoded or encoded.
    ///
    /// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn rewrite(&self, doc: &mut Document, emptied: &Emptied) -> Result<Zeroed> {
        let mut zeroed = Zeroed::new();
        let none = BTreeSet::new();
        for (id, sites) in &self.to_delete {
            let bytes = stream_content(self.pristine, *id)?;
            // The edit starts as a copy, so a stream nothing has written is the
            // same object in both, and is not decoded a second time.
            let unchanged = self.pristine.get_object(*id).ok() == doc.get_object(*id).ok()
                || stream_content(doc, *id)? == bytes;
            if !unchanged {
                return Err(Error::redaction(format!(
                    "content stream {id:?} changed after its text was read, so its glyphs \
                     cannot be located"
                )));
            }
            let mut content = parse_content(&bytes)?;
            let ends = emptied.get(id).unwrap_or(&none);
            let kerns = apply_deletions(&mut content, sites, ends)?;
            zeroed.extend(kerns.into_iter().map(|address| (*id, address)));
            let new_content = encoded(&content)?;
            doc.set_stream_content(*id, new_content)?;
        }
        Ok(zeroed)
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
    fn draw_covers(&self, doc: &mut Document, zeroed: &Zeroed) -> Result<()> {
        let covered = located(&self.to_delete, |cut| cut.cover.map(|cover| cover.color));
        if covered.is_empty() {
            return Ok(());
        }
        let marks = Marks {
            covered,
            removed: located_set(&self.to_delete, |cut| cut.cover.is_none()),
        };
        for block in self.blocks {
            let runs = self.box_runs(block, &marks.covered)?;
            let rects = self.moved_rects(block, &marks, zeroed)?;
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
    /// moved as far as the text before it on its line moves: back by each glyph
    /// `removed` and each kern `zeroed` there, as they close up, through the
    /// transform each copy of it is drawn with. A copy its clip hid stays put,
    /// hidden: a box marks only text that showed.
    ///
    /// # Errors
    ///
    /// As [`Streams::of`].
    fn moved_rects(
        &self,
        block: &TextBlock,
        marks: &Marks,
        zeroed: &Zeroed,
    ) -> Result<Vec<GlyphRect>> {
        let mut stream = Streams::new(self.pristine, block.page_id);
        // How far each line has closed up so far, and each covered glyph's move,
        // by its first character: both along the line in text space.
        let mut closed: BTreeMap<u64, f64> = BTreeMap::new();
        let mut moves: BTreeMap<usize, f64> = BTreeMap::new();
        for step in &block.steps {
            let line = closed.entry(step.line).or_default();
            let gone = match &step.mover {
                Mover::Glyph { glyph, chars, .. } => {
                    let glyph = stream.locate(glyph)?;
                    if marks.covered.contains_key(&glyph) && *line != 0.0 && !chars.is_empty() {
                        moves.insert(chars.start, -*line);
                    }
                    marks.removed.contains(&glyph)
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
            .map(|rect| match moves.get(&rect.chars.start) {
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
) -> Result<Deletions> {
    // Each glyph a detection asks to delete, with the color of the cover it
    // asks for, resolved per string before any cover needs its number: a
    // glyph both removed and covered is removed, and needs none.
    let mut on_pages: BTreeMap<u32, Vec<&Detection>> = BTreeMap::new();
    for detection in detections {
        on_pages.entry(detection.page).or_default().push(detection);
    }
    let mut requested: HashMap<(ObjectId, Address), Vec<Cut<Color>>> = HashMap::default();
    for block in blocks {
        let Some(on_page) = on_pages.get(&block.page) else {
            continue;
        };
        let mut stream = Streams::new(pristine, block.page_id);
        for detection in on_page {
            for glyph in block.offsets.glyph_bytes(detection.chars.clone()) {
                requested
                    .entry((stream.of(&glyph)?, glyph.address))
                    .or_default()
                    .push(Cut {
                        bytes: glyph.bytes,
                        cover: detection.cover,
                    });
            }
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
    Ok(to_delete)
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
/// earlier offsets stay valid, and put each covered run of them back as one
/// `TJ` number of exactly its advance.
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
/// its place on purpose, so the adjustments beside it stay.
fn apply_deletions(
    content: &mut Content,
    sites: &BTreeMap<Address, Vec<Cut>>,
    emptied: &BTreeSet<usize>,
) -> Result<BTreeSet<Address>> {
    // Each `TJ` array's strings that lose their first or last glyph, by
    // index, for each array: its kerns are zeroed once every string is
    // drained, in one pass however many lost glyphs.
    let mut edges: BTreeMap<(StreamTarget, OperandAt), Edges> = BTreeMap::new();
    let mut covers: Vec<StringCovers> = Vec::new();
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
            covers.push(StringCovers {
                address: *address,
                covers: drained.covers,
            });
        }
    }
    let mut zeroed = BTreeSet::new();
    for (&(stream, at), edges) in &edges {
        if let Some(Object::Array(items)) = content.operations[at.op].operands.get_mut(at.operand) {
            zeroed.extend(zero_kerns(items, edges).into_iter().map(|item| Address {
                stream,
                at,
                item: Some(item),
            }));
        }
    }
    put_covers(content, covers, emptied)?;
    Ok(zeroed)
}

/// Put each covered run back where it was drained from, as the `TJ` number
/// `covers` gives it at its offset in its drained string: each `TJ` array with
/// covered elements is rebuilt once, its elements split around their numbers; a
/// string shown by `Tj`, `'` or `"` becomes a `TJ` array, the line move and
/// spacing `'` and `"` make written as their own operators, last operation
/// first so earlier addresses stay valid.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] for an address that no longer names a string.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
fn put_covers(
    content: &mut Content,
    mut strings: Vec<StringCovers>,
    emptied: &BTreeSet<usize>,
) -> Result<()> {
    strings.sort_by_key(|string| Reverse(string.address));
    // Each `TJ` array's covered elements, by index, split once every string
    // is known, so the array is rebuilt in one pass.
    let mut arrays: BTreeMap<OperandAt, BTreeMap<usize, Vec<Object>>> = BTreeMap::new();
    let mut shown = Vec::new();
    for StringCovers { address, covers } in strings {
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
                    .insert(k, split(bytes, *format, &covers));
            }
            (Object::String(bytes, format), None) => {
                shown.push(ShownString {
                    op: address.at.op,
                    pieces: split(bytes, *format, &covers),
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
/// its offset, as the elements of a `TJ` array: no empty string.
fn split(bytes: &[u8], format: StringFormat, covers: &[Cover]) -> Vec<Object> {
    let mut pieces = Vec::new();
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

/// Zero the numeric position adjustments of the `TJ` array `items` beside a
/// deleted glyph: those after a string that lost its last glyph, and those
/// before one that lost its first, each up to the nearest string that drew a
/// glyph before any deletion (one empty all along sets nothing apart). `edges`
/// gives what each string lost. One pass each way, so every element is visited
/// twice however many strings lost glyphs.
///
/// The numbers are zeroed in place rather than removed: other [`Deletions`]
/// entries for the same operation address array elements by index, so removing
/// an element would invalidate those indices. A zero adjustment draws nothing
/// and carries no position information. Returns the index of each number
/// zeroed.
fn zero_kerns(items: &mut [Object], edges: &Edges) -> BTreeSet<usize> {
    let mut zeroed = BTreeSet::new();
    let forward = items.iter_mut().enumerate();
    zero_beyond(forward, edges, |lost| lost.last, &mut zeroed);
    let backward = items.iter_mut().enumerate().rev();
    zero_beyond(backward, edges, |lost| lost.first, &mut zeroed);
    zeroed
}

/// One pass of [`zero_kerns`] over `items` in the order given: the numbers
/// following a string whose glyph at the `end` facing them was deleted are
/// zeroed, up to the next string that drew a glyph before any deletion.
fn zero_beyond<'a>(
    items: impl Iterator<Item = (usize, &'a mut Object)>,
    edges: &Edges,
    end: impl Fn(&Lost) -> bool,
    zeroed: &mut BTreeSet<usize>,
) {
    let mut zeroing = false;
    for (index, item) in items {
        match item {
            Object::Integer(_) if zeroing => {
                *item = Object::Integer(0);
                zeroed.insert(index);
            }
            Object::Real(_) if zeroing => {
                *item = Object::Real(0.0);
                zeroed.insert(index);
            }
            Object::Integer(_) | Object::Real(_) => {}
            // A string drew a glyph before any deletion if it lost one or
            // still has bytes.
            Object::String(bytes, _) if edges.contains_key(&index) || !bytes.is_empty() => {
                zeroing = edges.get(&index).is_some_and(&end);
            }
            Object::String(..) => {}
            _ => zeroing = false,
        }
    }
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
        apply_deletions(&mut content, &to_delete, &BTreeSet::new()).unwrap();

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
        apply_deletions(&mut content, &sites, &BTreeSet::new()).unwrap();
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
        apply_deletions(&mut content, &sites, &BTreeSet::new()).unwrap();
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
        apply_deletions(&mut content, &to_delete, &BTreeSet::new()).unwrap();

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
        apply_deletions(&mut content, &to_delete, &BTreeSet::new()).unwrap();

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
            &BTreeSet::new(),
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
        apply_deletions(&mut content, &to_delete, &BTreeSet::new()).unwrap();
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
        apply_deletions(&mut content, &to_delete, &BTreeSet::new()).unwrap();

        let arr = tj_array(&content);
        assert_eq!(arr[0], Object::string_literal("a"));
        assert_eq!(arr[1], Object::Integer(0));
        assert_eq!(arr[3], Object::Integer(0));
        assert_eq!(arr[4], Object::string_literal("c"));
    }
}
