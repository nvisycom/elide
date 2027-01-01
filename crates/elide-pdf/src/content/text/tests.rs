//! The text reader's and redaction's tests.

use elide_core::ErrorKind;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, Stream, dictionary};

use super::*;
use crate::pdf::reader::{DeviceRect, GlyphRect, Point};
use crate::sanitize::{Check, Rebuild};
use crate::test_util::{DocBuilder, Page, to_unicode_cmap, type1};

/// Every stream of the PDF `bytes`, decoded, as text.
fn streams_of(bytes: &[u8]) -> String {
    let doc = Document::load_mem(bytes).unwrap();
    doc.objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .map(|stream| {
            String::from_utf8_lossy(
                &stream
                    .decompressed_content()
                    .unwrap_or(stream.content.clone()),
            )
            .into_owned()
        })
        .collect()
}

/// An empty range covers no character, so it selects no glyph, even inside
/// a ligature's characters.
#[test]
fn an_empty_range_selects_no_glyph() {
    let ligature = GlyphBytes {
        address: Address {
            stream: StreamTarget::PageContent,
            at: OperandAt { op: 0, operand: 0 },
            item: None,
        },
        bytes: 0..1,
        code: 0,
        font: 0,
    };
    let map = OffsetMap::new(vec![OffsetRun {
        chars: 3..5,
        source: Some(ligature),
    }]);
    assert_eq!(map.glyph_bytes(4..4).count(), 0);
    assert_eq!(map.glyph_bytes(4..5).count(), 1);
}

/// A range selects exactly the glyphs whose characters it overlaps, from
/// anywhere in the page's runs, and never the gaps between them.
#[test]
fn a_range_selects_the_glyphs_it_overlaps() {
    let glyph = |byte: usize| GlyphBytes {
        address: Address {
            stream: StreamTarget::PageContent,
            at: OperandAt { op: 0, operand: 0 },
            item: None,
        },
        bytes: byte..byte + 1,
        code: 0,
        font: 0,
    };
    // "ab cd": two glyphs, a gap, two glyphs.
    let map = OffsetMap::new(vec![
        OffsetRun {
            chars: 0..1,
            source: Some(glyph(0)),
        },
        OffsetRun {
            chars: 1..2,
            source: Some(glyph(1)),
        },
        OffsetRun {
            chars: 2..3,
            source: None,
        },
        OffsetRun {
            chars: 3..4,
            source: Some(glyph(2)),
        },
        OffsetRun {
            chars: 4..5,
            source: Some(glyph(3)),
        },
    ]);
    let starts = |chars: Range<usize>| -> Vec<usize> {
        map.glyph_bytes(chars)
            .map(|glyph| glyph.bytes.start)
            .collect()
    };
    assert_eq!(starts(0..5), [0, 1, 2, 3]);
    assert_eq!(starts(1..4), [1, 2]);
    assert_eq!(starts(2..3), [] as [usize; 0]);
    assert_eq!(starts(4..5), [3]);
    assert_eq!(starts(5..9), [] as [usize; 0]);
}

/// Text a tiling pattern draws is detected and deleted like the page's: the
/// pattern's one stream draws every tile.
#[test]
fn text_in_a_tiling_pattern_is_found_and_deleted() {
    tiling_text(Object::Integer(1), 1);
}

/// A tiling pattern whose `/PatternType` is the real `1.0` is still a
/// tiling pattern, and its text is still found.
#[test]
fn a_real_pattern_type_is_still_a_tiling_pattern() {
    tiling_text(Object::Real(1.0), 1);
}

/// A pattern selected before every fill, more times than the page's walk
/// budget, is walked once: its text reads once and the page is not refused.
#[test]
fn a_pattern_selected_many_times_is_walked_once() {
    tiling_text(Object::Integer(1), 5_000);
}

/// The visible glyph boxes of the text a tiling pattern draws, its page
/// painting with it as `content` draws.
fn tiled_rects(content: &[u8]) -> Vec<DeviceRect> {
    visible(&tiled_block(content))
}

/// The visible glyph boxes of `block`.
fn visible(block: &TextBlock) -> Vec<DeviceRect> {
    block.rects.iter().filter_map(GlyphRect::visible).collect()
}

/// The text block of a page painting with a tiling pattern as `content`
/// draws.
fn tiled_block(content: &[u8]) -> TextBlock {
    let bytes = tiling_document(Object::Integer(1), content.to_vec());
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    pdf.read(Text).unwrap().remove(0)
}

/// A pattern's text shows on every tile it paints: its glyph boxes are
/// placed on each, from its cell (50 by 20 points) out.
#[test]
fn pattern_text_is_placed_on_each_tile_painted() {
    let one = tiled_rects(b"/Pattern cs /P0 scn 0 0 50 20 re f");
    assert!(!one.is_empty());
    let four = tiled_rects(b"/Pattern cs /P0 scn 0 0 100 40 re f");
    assert_eq!(four.len(), 4 * one.len());
    assert!(
        four.iter()
            .any(|glyph| glyph.min_x >= 50.0 && glyph.min_y > 15.0),
        "no box on the far tile: {four:?}"
    );
}

/// A glyph straddling the gap between two regions painting its tile shows
/// in each, apart: a box per region, neither over the gap the pattern does
/// not paint.
#[test]
fn a_glyph_between_regions_shows_in_each_apart() {
    let block = tiled_block(b"/Pattern cs /P0 scn 0 0 9 20 re f 11 0 39 20 re f");
    let straddling: Vec<DeviceRect> = block
        .rects
        .iter()
        .filter(|glyph| glyph.chars == (1..2))
        .filter_map(GlyphRect::visible)
        .collect();
    assert_eq!(straddling.len(), 2, "{straddling:?}");
    for rect in visible(&block) {
        assert!(
            rect.max_x <= 9.0 || rect.min_x >= 11.0,
            "a box spans the gap: {rect:?}"
        );
    }
}

/// A region painted twice places its tiles once, so painting over the same
/// tiles again is not charged again.
#[test]
fn tiles_painted_twice_are_placed_once() {
    let once = tiled_rects(b"/Pattern cs /P0 scn 0 0 100 40 re f");
    let twice = tiled_rects(b"/Pattern cs /P0 scn 0 0 100 40 re f 0 0 100 40 re f");
    assert_eq!(once.len(), twice.len());
}

/// Tiles far past where a float places them exactly, or more than the
/// page's budget, refuse the page rather than place without bound.
#[test]
fn tiles_past_the_budget_are_refused() {
    for content in [
        &b"/Pattern cs /P0 scn -1000000000000000000000.0 0 2000000000000000000000.0 20 re f"[..],
        b"/Pattern cs /P0 scn 0 0 1000000 1000000 re f",
    ] {
        let bytes = tiling_document(Object::Integer(1), content.to_vec());
        let pdf = Pdf::open(&bytes)
            .unwrap()
            .read(Rebuild::default())
            .unwrap()
            .pdf;
        let error = pdf.read(Text).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ResourceLimit);
    }
}

/// A pattern selected but never painted shows its text nowhere, so its page
/// shows no text, though the text is located for redaction.
#[test]
fn an_unpainted_pattern_places_no_box() {
    assert!(tiled_rects(b"/Pattern cs /P0 scn").is_empty());
    let block = tiled_block(b"/Pattern cs /P0 scn");
    assert!(block.text.contains("Jane Roe") && !block.shows_text());
    assert!(tiled_block(b"/Pattern cs /P0 scn 0 0 50 20 re f").shows_text());
}

/// A clip bounds what a fill paints: a fill of four tiles clipped to one
/// places the pattern's text on that one.
#[test]
fn a_clip_bounds_the_tiles_painted() {
    let one = tiled_rects(b"/Pattern cs /P0 scn 0 0 50 20 re f");
    let clipped = tiled_rects(b"/Pattern cs /P0 scn 0 0 50 20 re W n 0 0 100 40 re f");
    assert_eq!(clipped.len(), one.len());
    let restored = tiled_rects(
        b"q /Pattern cs /P0 scn 0 0 50 20 re W n Q /Pattern cs /P0 scn 0 0 100 40 re f",
    );
    assert_eq!(restored.len(), 4 * one.len());
}

/// Pattern text shows on a tile only where it is painted: a fill of the
/// tile's top edge shows none of the text on its baseline, and one of its
/// right edge only the glyphs that reach it.
#[test]
fn a_tile_shows_only_where_it_is_painted() {
    assert!(tiled_rects(b"/Pattern cs /P0 scn 0 15 50 5 re f").is_empty());
    let right = tiled_rects(b"/Pattern cs /P0 scn 40 0 10 20 re f");
    let all = tiled_rects(b"/Pattern cs /P0 scn 0 0 50 20 re f");
    assert!(!right.is_empty() && right.len() < all.len(), "{right:?}");
    assert!(right.iter().all(|glyph| glyph.max_x > 40.0), "{right:?}");
}

/// Text paints with a pattern as its rendering mode draws it: filled,
/// stroked, or, invisible, not at all; and nothing paints at zero alpha.
#[test]
fn text_and_alpha_paint_as_drawn() {
    let shown = |mode: &str| {
        tiled_rects(
            format!(
                "BT /F2 12 Tf 0 5 Td {mode} Tr /Pattern cs /P0 scn /Pattern CS /P0 SCN \
                 (xxxxx) Tj ET"
            )
            .as_bytes(),
        )
        .len()
    };
    let text = tiled_rects(b"BT /F2 12 Tf 0 5 Td (xxxxx) Tj ET").len();
    assert!(shown("0") > text && shown("1") > text);
    assert_eq!(shown("3"), text);
    assert!(tiled_rects(b"/Clear gs /Pattern cs /P0 scn 0 0 50 20 re f").is_empty());
}

/// A glyph the clip hides has no box, though its text is read; text shown
/// under a clipping mode clips what follows its text object.
#[test]
fn clips_bound_glyphs_and_text_clips_what_follows() {
    let clipped = tiled_block(b"0 0 1 1 re W n BT /F2 12 Tf 50 50 Td (xx) Tj ET");
    assert!(clipped.text.contains("xx") && visible(&clipped).is_empty());
    let after_text_clip =
        tiled_rects(b"BT /F2 12 Tf 0 50 Td 7 Tr (x) Tj ET /Pattern cs /P0 scn 0 0 50 20 re f");
    assert_eq!(after_text_clip.iter().filter(|g| g.min_y < 40.0).count(), 0);
}

/// A stencil mask paints its unit square with the fill pattern.
#[test]
fn a_stencil_mask_paints_with_the_pattern() {
    let one = tiled_rects(b"/Pattern cs /P0 scn 0 0 50 20 re f");
    let stencil = tiled_rects(b"q 50 0 0 20 0 0 cm /Pattern cs /P0 scn /Sm Do Q");
    assert_eq!(stencil.len(), one.len());
}

/// A pattern drawing no text needs no tiles, however tiny they are.
#[test]
fn a_pattern_of_no_text_is_not_tiled() {
    tiled_block(b"/Pattern cs /G0 scn 0 0 100 100 re f");
}

/// A stroke paints past its path by its width: a line along a row boundary
/// paints the tiles on either side.
#[test]
fn a_stroke_paints_its_width() {
    assert!(!tiled_rects(b"/Pattern CS /P0 SCN 4 w 1 j 0 20 m 100 20 l S").is_empty());
}

/// A form fills with the pattern its caller selected; one selecting the
/// pattern itself, drawn at two places, tiles each on its own grid; and a
/// pattern filling another's cell shows on each of that one's tiles.
#[test]
fn patterns_follow_forms_and_other_patterns() {
    let one = tiled_rects(b"/Pattern cs /P0 scn 0 0 50 20 re f");
    assert_eq!(tiled_rects(b"/Pattern cs /P0 scn /Fm Do").len(), one.len());
    // A fill a form's `/BBox` clips away paints nothing.
    assert!(tiled_rects(b"/Pattern cs /P0 scn /Fo Do").is_empty());

    let twice = tiled_rects(b"q /Fs Do Q q 1 0 0 1 25 0 cm /Fs Do Q");
    assert_eq!(twice.len(), 2 * one.len());
    let start = one
        .iter()
        .map(|glyph| glyph.min_x)
        .fold(f64::INFINITY, f64::min);
    assert!(
        twice
            .iter()
            .any(|glyph| (glyph.min_x - (start + 25.0)).abs() < 1e-6),
        "no box on the second form's grid: {twice:?}"
    );

    let nested = tiled_rects(b"/Pattern cs /Q0 scn 0 0 100 20 re f");
    assert_eq!(nested.len(), 2 * one.len());
    assert!(nested.iter().any(|glyph| glyph.min_x >= 50.0));
}

/// Selecting a pattern paints nothing, so its cell's text is read apart
/// from the text the page shows around the selection, never inside it.
#[test]
fn a_selected_pattern_reads_apart_from_the_text_around_it() {
    let bytes = tiling_document(
        Object::Integer(1),
        b"BT /F1 12 Tf 10 50 Td (alice@) Tj /Pattern cs /P0 scn (example.com) Tj ET".to_vec(),
    );
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let text = &pdf.read(Text).unwrap()[0].text;
    assert_eq!(text, "alice@example.com Jane Roe ");
}

/// A pattern that draws no text adds no gap: the text around its selection
/// reads as one.
#[test]
fn a_pattern_drawing_no_text_leaves_no_gap() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let pattern = pdf.stream(
        dictionary! {
            "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            "XStep" => 10, "YStep" => 10,
        },
        b"0 0 5 5 re f".to_vec(),
    );
    pdf.page(
        Page::new()
            .font("F1", font)
            .resource("Pattern", "P0", pattern)
            .content(b"BT /F1 12 Tf 10 50 Td (ali) Tj /Pattern cs /P0 scn (ce) Tj ET".to_vec())
            .size(100, 100),
    );
    let bytes = pdf.bytes();
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    assert_eq!(pdf.read(Text).unwrap()[0].text, "alice");
}

/// Every glyph `blocks`' first page draws that `chars` doesn't, by its
/// origin.
fn origins_outside(blocks: &[TextBlock], chars: Range<usize>) -> Vec<Point> {
    blocks[0]
        .rects
        .iter()
        .filter(|glyph| glyph.chars.end <= chars.start || glyph.chars.start >= chars.end)
        .map(|glyph| glyph.transform.origin())
        .collect()
}

/// Whether the origins `a` and `b` are the same, each within 0.001 pt.
fn same_origins(a: &[Point], b: &[Point]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(&a, &b)| {
            let apart = a - b;
            apart.x.abs() < 1e-3 && apart.y.abs() < 1e-3
        })
}

/// The cover boxes the page `number` of `pdf` draws, as corners: the `re`
/// rectangles after the first `cs` selecting a cover's color space, which
/// only the covers select.
fn boxes(pdf: &Pdf, number: u32) -> Vec<[f64; 4]> {
    let id = pdf.doc().get_pages()[&number];
    let content = Content::decode(&pdf.doc().get_page_content(id)).unwrap();
    content
        .operations
        .iter()
        .skip_while(|op| !selects_cover_space(op))
        .filter(|op| op.operator == "re")
        .map(|op| {
            let [x, y, w, h] = [0, 1, 2, 3].map(|i| op.operands[i].as_float().unwrap() as f64);
            [x, y, x + w, y + h]
        })
        .collect()
}

/// Whether `op` selects the colour space the covers draw in, which starts
/// them.
fn selects_cover_space(op: &Operation) -> bool {
    op.operator == "cs"
        && op
            .operands
            .first()
            .and_then(|name| name.as_name().ok())
            .is_some_and(|name| name.starts_with(b"Cover"))
}

/// The colors the covers on `pdf`'s page `number` are filled in, each as
/// `r g b` in `0..=255`.
fn fill_colors(pdf: &Pdf, number: u32) -> Vec<[u8; 3]> {
    let id = pdf.doc().get_pages()[&number];
    let content = Content::decode(&pdf.doc().get_page_content(id)).unwrap();
    content
        .operations
        .iter()
        .skip_while(|op| !selects_cover_space(op))
        .filter(|op| op.operator == "sc")
        .map(|op| [0, 1, 2].map(|i| (op.operands[i].as_float().unwrap() * 255.0).round() as u8))
        .collect()
}

/// The rebuilt document drawing `content` in Helvetica as `/F1`, its text
/// read, and `detections` redacted from it, its text read again.
fn covered(content: &[u8], detections: &[Detection]) -> (Vec<TextBlock>, Pdf, Vec<TextBlock>) {
    tagged(content, &[], detections)
}

/// A structure element for [`tagged`]: its type, the index of its parent
/// among the elements before it (`None` under the root), and the marked
/// content it holds.
struct Element {
    role: &'static str,
    parent: Option<usize>,
    mcids: &'static [i64],
}

/// As [`covered`], the page tagged with a structure tree of `elements`,
/// the content's marked content tied to them by `/MCID`; untagged when
/// there are none.
fn tagged(
    content: &[u8],
    elements: &[Element],
    detections: &[Detection],
) -> (Vec<TextBlock>, Pdf, Vec<TextBlock>) {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let mut page = Page::new()
        .font("F1", font)
        .content(content.to_vec())
        .size(300, 100);
    if !elements.is_empty() {
        let root = pdf.doc().new_object_id();
        let ids: Vec<ObjectId> = elements.iter().map(|_| pdf.doc().new_object_id()).collect();
        let mut parents = Vec::new();
        for (element, &id) in elements.iter().zip(&ids) {
            let parent = element.parent.map_or(root, |index| ids[index]);
            let kids: Vec<Object> = element
                .mcids
                .iter()
                .map(|&mcid| Object::Integer(mcid))
                .chain(
                    elements
                        .iter()
                        .zip(&ids)
                        .filter(|(child, _)| child.parent.is_some_and(|p| ids[p] == id))
                        .map(|(_, &child)| Object::Reference(child)),
                )
                .collect();
            pdf.doc().objects.insert(
                id,
                Object::Dictionary(dictionary! {
                    "Type" => "StructElem",
                    "S" => element.role,
                    "P" => parent,
                    "K" => kids,
                }),
            );
            for &mcid in element.mcids {
                let index = usize::try_from(mcid).unwrap();
                parents.resize(parents.len().max(index + 1), Object::Null);
                parents[index] = Object::Reference(id);
            }
        }
        let top: Vec<Object> = elements
            .iter()
            .zip(&ids)
            .filter(|(element, _)| element.parent.is_none())
            .map(|(_, &id)| Object::Reference(id))
            .collect();
        pdf.doc().objects.insert(
            root,
            Object::Dictionary(dictionary! {
                "Type" => "StructTreeRoot",
                "K" => top,
                "ParentTree" => dictionary! { "Nums" => vec![Object::Integer(0), Object::Array(parents)] },
            }),
        );
        pdf.catalog("StructTreeRoot", root);
        pdf.catalog("MarkInfo", dictionary! { "Marked" => true });
        page = page.set("StructParents", 0);
    }
    pdf.page(page);
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections,
    })
    .unwrap();
    let out = edit.finish().unwrap();
    out.read(Check::default()).unwrap();
    let after = out.read(Text).unwrap();
    (before, out, after)
}

/// Covered text is deleted, the text after it stays exactly where it was,
/// and a box is drawn over where it showed.
#[test]
fn covered_text_keeps_its_place_under_a_box() {
    let (before, out, after) = covered(
        b"BT /F1 12 Tf 1.5 Tc 4 Tw 110 Tz 10 50 Td (Call Jane Roe now) Tj ET",
        &[Detection::new(1, 5..13).covering(Color::BLACK)],
    );
    assert!(!streams_of(&out.bytes()).contains("Jane"));
    let (kept, now) = (
        origins_outside(&before, 5..13),
        origins_outside(&after, 0..0),
    );
    assert!(same_origins(&kept, &now), "{kept:?} against {now:?}");
    let expected = before[0].geometry().lines_for(5..13);
    let drawn = boxes(&out, 1);
    assert_eq!(drawn.len(), 1);
    let line = expected[0];
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    assert!(
        near(drawn[0][0], line.min_x)
            && near(drawn[0][1], line.min_y)
            && near(drawn[0][2], line.max_x)
            && near(drawn[0][3], line.max_y),
        "{drawn:?} against {line:?}"
    );
}

/// Each cover's box is filled in its own color: covers of two colors on one
/// line are two boxes, one fill each, never joined across the gap between
/// them.
#[test]
fn each_cover_is_boxed_in_its_color() {
    let red = Color::rgb(200, 0, 0);
    let (_, out, _) = covered(
        b"BT /F1 12 Tf 10 50 Td [(Call Jane) -300 (Roe now)] TJ ET",
        &[
            Detection::new(1, 5..9).covering(red),
            Detection::new(1, 10..13).covering(Color::BLACK),
        ],
    );
    assert_eq!(boxes(&out, 1).len(), 2);
    assert_eq!(fill_colors(&out, 1), [[200, 0, 0], [0, 0, 0]]);
}

/// Covers are filled in a calibrated RGB space the page names, so a page's
/// `DefaultRGB` leaves their color as asked.
#[test]
fn covers_fill_in_a_calibrated_space_of_their_own() {
    let (_, out, _) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call Jane Roe now) Tj ET",
        &[Detection::new(1, 5..9).covering(Color::BLACK)],
    );
    let doc = out.doc();
    let page = doc.get_dictionary(doc.get_pages()[&1]).unwrap();
    let resources = page.get(b"Resources").and_then(Object::as_dict).unwrap();
    let spaces = resources
        .get(b"ColorSpace")
        .and_then(Object::as_dict)
        .unwrap();
    let space = spaces.get(b"Cover0").and_then(Object::as_array).unwrap();
    assert_eq!(space[0].as_name().unwrap(), b"CalRGB");
    let content = Content::decode(&doc.get_page_content(doc.get_pages()[&1])).unwrap();
    assert!(content.operations.iter().any(selects_cover_space));
}

/// In a `TJ` array the kerns beside a covered glyph keep their place, and a
/// line shown by `'` keeps its line move: every other glyph stays where it
/// was.
#[test]
fn covered_text_keeps_kerns_and_line_moves() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 14 TL 10 60 Td [(Jane) -300 (Roe) 120 (x)] TJ (Ann Lee) ' ET",
        &[
            Detection::new(1, 5..8).covering(Color::BLACK),
            Detection::new(1, 10..13).covering(Color::BLACK),
        ],
    );
    let mut kept = before[0].rects.clone();
    kept.retain(|glyph| {
        !(5..8).contains(&glyph.chars.start) && !(10..13).contains(&glyph.chars.start)
    });
    let kept: Vec<Point> = kept.iter().map(|glyph| glyph.transform.origin()).collect();
    let now = origins_outside(&after, 0..0);
    assert!(same_origins(&kept, &now), "{kept:?} against {now:?}");
}

/// One string can lose a removed span and keep a covered one: the removed
/// closes up, and what follows the covered keeps its place relative to it.
#[test]
fn removed_and_covered_spans_share_a_string() {
    let (before, out, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Jane Roe at Acme) Tj ET",
        &[
            Detection::new(1, 0..5),
            Detection::new(1, 12..16).covering(Color::BLACK),
        ],
    );
    assert!(!streams_of(&out.bytes()).contains("Jane"));
    assert!(!streams_of(&out.bytes()).contains("Acme"));
    assert_eq!(after[0].text.trim(), "Roe at");
    // "Roe at " moved left by "Jane "'s width; nothing follows the cover.
    let shift = before[0].rects[5].transform.origin().x - after[0].rects[0].transform.origin().x;
    assert!(shift > 0.0);
    assert_eq!(boxes(&out, 1).len(), 1);
}

/// The x of the origin of the first glyph of `word` on the first page.
fn origin_of(blocks: &[TextBlock], word: &str) -> f64 {
    let at = blocks[0].text[..blocks[0].text.find(word).unwrap()]
        .chars()
        .count();
    let glyph = blocks[0]
        .rects
        .iter()
        .find(|g| g.chars.start == at)
        .unwrap();
    glyph.transform.origin().x
}

/// The one box drawn on `out`'s first page, checked to sit exactly over the
/// gap the covered characters `cover` of `before` leave in `after`, which
/// moved left by `moved`, and over no character left.
fn box_over_gap(
    before: &[TextBlock],
    out: &Pdf,
    after: &[TextBlock],
    cover: Range<usize>,
    moved: f64,
) {
    let drawn = boxes(out, 1);
    assert_eq!(drawn.len(), 1, "{drawn:?}");
    let [x0, y0, x1, y1] = drawn[0];
    let line = before[0].geometry().lines_for(cover)[0];
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    assert!(
        near(x0, line.min_x - moved)
            && near(x1, line.max_x - moved)
            && near(y0, line.min_y)
            && near(y1, line.max_y),
        "{:?} against {line:?} moved {moved}",
        drawn[0]
    );
    for glyph in visible(&after[0]) {
        let apart_x = glyph.max_x <= x0 + 1e-3 || glyph.min_x >= x1 - 1e-3;
        let apart_y = glyph.max_y <= y0 + 1e-3 || glyph.min_y >= y1 - 1e-3;
        assert!(apart_x || apart_y, "the box {:?} hides {glyph:?}", drawn[0]);
    }
}

/// A removal before a cover on its line closes up, so the box moves with
/// the covered gap: over it, and over none of the text after it.
#[test]
fn a_box_moves_with_text_a_removal_closes_up() {
    let (before, out, after) = covered(
        b"BT /F1 24 Tf 20 60 Td (Call Jane Roe at Acme Ltd now) Tj ET",
        &[
            Detection::new(1, 5..10),
            Detection::new(1, 17..21).covering(Color::BLACK),
        ],
    );
    assert!(!streams_of(&out.bytes()).contains("Acme"));
    let moved = origin_of(&before, "Roe") - origin_of(&after, "Roe");
    assert!(moved > 0.0);
    box_over_gap(&before, &out, &after, 17..21, moved);
}

/// In a `TJ` array a removal's zeroed kern closes up too, and the box moves
/// by both.
#[test]
fn a_box_moves_by_a_zeroed_kern_too() {
    let (before, out, after) = covered(
        b"BT /F1 24 Tf 20 60 Td [(Call Jane) -400 (Roe at Acme Ltd)] TJ ET",
        &[
            Detection::new(1, 5..9),
            Detection::new(1, 17..21).covering(Color::BLACK),
        ],
    );
    let moved = origin_of(&before, "Roe") - origin_of(&after, "Roe");
    assert!(moved > 0.0);
    box_over_gap(&before, &out, &after, 17..21, moved);
}

/// A `cm` between a removal and a cover on one line scales the text after
/// it, which closes up as far on the page as the removal was wide, and the
/// box moves as the text does.
#[test]
fn a_box_moves_under_a_cm_between_removal_and_cover() {
    let content = b"BT /F1 24 Tf 20 60 Td (Call Jane ) Tj 1.5 0 0 1 -63.352 0 cm \
                    (Roe at Acme Ltd) Tj ET";
    let text = |blocks: &[TextBlock], word: &str| {
        let start = blocks[0].text.find(word).unwrap();
        start..start + word.len()
    };
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(content.to_vec())
            .size(600, 200),
    );
    let source = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = source.read(Text).unwrap();
    let (jane, acme) = (text(&before, "Jane "), text(&before, "Acme"));
    let (_, out, after) = covered(
        content,
        &[
            Detection::new(1, jane),
            Detection::new(1, acme.clone()).covering(Color::BLACK),
        ],
    );
    let moved = origin_of(&before, "Roe") - origin_of(&after, "Roe");
    assert!(near(moved, 2.446 * 24.0));
    box_over_gap(&before, &out, &after, acme, moved);
}

/// A pattern's covered text after a removal is boxed on every tile, each
/// box moved through its own tile's placement: the pattern drawn at twice
/// its size moves each box twice as far.
#[test]
fn a_tiled_cover_moves_on_every_tile() {
    let bytes = tiling_document(
        Object::Integer(1),
        b"/Pattern cs /P0 scn 0 0 100 80 re f".to_vec(),
    );
    let mut doc = Document::load_mem(&bytes).unwrap();
    let text_pattern = doc
        .objects
        .values_mut()
        .filter_map(|object| object.as_stream_mut().ok())
        .find(|stream| {
            stream
                .dict
                .get(b"Resources")
                .and_then(Object::as_dict)
                .is_ok_and(|resources| resources.has(b"Font"))
                && stream.dict.has(b"PatternType")
        })
        .unwrap();
    text_pattern.dict.set(
        "Matrix",
        vec![2.into(), 0.into(), 0.into(), 2.into(), 0.into(), 0.into()],
    );
    let mut scaled = Vec::new();
    doc.save_to(&mut scaled).unwrap();
    let pdf = Pdf::open(&scaled)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    assert_eq!(before[0].text.trim_end(), "Jane Roe");
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &[
            Detection::new(1, 0..5),
            Detection::new(1, 5..8).covering(Color::BLACK),
        ],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    out.read(Check::default()).unwrap();
    // Each tile's "Roe" closes up to where its "Jane " began, on its own
    // tile's line.
    let corner = |g: &GlyphRect| {
        let rect = g.visible().unwrap();
        Point::new(rect.min_x, rect.min_y)
    };
    let mut expected: Vec<Point> = before[0]
        .rects
        .iter()
        .filter(|g| g.chars.start == 0)
        .map(corner)
        .collect();
    let roe = before[0].rects.iter().filter(|g| g.chars.start == 5);
    assert!(roe.clone().all(|g| g.extent.min_x > 1.0), "nothing to move");
    let mut drawn: Vec<Point> = boxes(&out, 1)
        .iter()
        .map(|b| Point::new(b[0], b[1]))
        .collect();
    expected.sort_by(|a, b| a.y.total_cmp(&b.y));
    drawn.sort_by(|a, b| a.y.total_cmp(&b.y));
    assert_eq!(drawn.len(), 2, "{drawn:?}");
    assert_eq!(expected.len(), 2, "{expected:?}");
    assert!(
        same_origins(&drawn, &expected),
        "{drawn:?} against {expected:?}"
    );
}

/// Tiles side by side draw a covered word on one line each: each gets a box
/// of its own, none spanning the gap between them.
#[test]
fn tiles_side_by_side_are_boxed_apart() {
    let bytes = tiling_document(
        Object::Integer(1),
        b"/Pattern cs /P0 scn 0 0 100 20 re f".to_vec(),
    );
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &[Detection::new(1, 5..8).covering(Color::BLACK)],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    let drawn = boxes(&out, 1);
    assert_eq!(drawn.len(), 2, "{drawn:?}");
    for b in &drawn {
        assert!(b[2] - b[0] < 30.0, "a box spans the tiles: {drawn:?}");
    }
}

/// A word covered across two regions painting its tile, with a gap the
/// pattern does not paint between them, is boxed in each region, its glyphs
/// there joined, and never over the gap.
#[test]
fn a_cover_across_regions_leaves_the_gap() {
    let bytes = tiling_document(
        Object::Integer(1),
        b"/Pattern cs /P0 scn 0 0 4 20 re f 20 0 30 20 re f".to_vec(),
    );
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    assert_eq!(&before[0].text[..8], "Jane Roe");
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &[Detection::new(1, 0..8).covering(Color::BLACK)],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    let drawn = boxes(&out, 1);
    assert_eq!(drawn.len(), 2, "{drawn:?}");
    for b in &drawn {
        assert!(
            b[2] <= 4.0 + 1e-6 || b[0] >= 20.0 - 1e-6,
            "a box spans the gap: {drawn:?}"
        );
    }
}

/// A box moves with its text but keeps to the clip it was drawn under, and
/// marks only text that showed: covered text moved past the clip's edge
/// loses the part beyond it, and covered text a clip hid draws no box, even
/// moved into the clip by a removal before it.
#[test]
fn a_moved_box_keeps_to_its_clip() {
    let drawn = |clip: &[u8]| {
        let content = [clip, b" BT /F1 20 Tf 10 50 Td (AB) Tj ET"].concat();
        let (_, out, _) = covered(
            &content,
            &[
                Detection::new(1, 0..1),
                Detection::new(1, 1..2).covering(Color::BLACK),
            ],
        );
        boxes(&out, 1)
    };
    // Shown from x = 20, "B" moves to 10 but shows only from the clip.
    let shown = drawn(b"20 0 280 100 re W n");
    assert_eq!(shown.len(), 1, "{shown:?}");
    let (min, max) = (shown[0][0], shown[0][2]);
    assert!((min - 20.0).abs() < 1e-3 && max < 24.0, "{min} {max}");
    // Hidden past x = 20, "B" moves to 10, under the clip, unboxed.
    let hidden = drawn(b"0 0 20 100 re W n");
    assert!(hidden.is_empty(), "{hidden:?}");
}

/// A removal on another line moves nothing on this one: a line starts where
/// its line matrix puts it, whatever the line before lost.
#[test]
fn a_removal_on_another_line_leaves_the_box() {
    let (before, out, after) = covered(
        b"BT /F1 24 Tf 30 TL 20 80 Td (Call Jane Roe) Tj T* (at Acme Ltd) Tj ET",
        &[
            Detection::new(1, 5..10),
            Detection::new(1, 17..21).covering(Color::BLACK),
        ],
    );
    assert_eq!(&before[0].text[17..21], "Acme");
    box_over_gap(&before, &out, &after, 17..21, 0.0);
}

/// Where the pen is left once `content`, drawn as [`covered`] draws it, has
/// drawn its last glyph: that glyph's box's right edge.
fn pen_after(content: &str) -> f64 {
    let (before, _, _) = covered(content.as_bytes(), &[]);
    before[0].rects.last().unwrap().extent.max_x
}

/// The right edge of the box of the last glyph of `word` on the first page.
fn end_of(blocks: &[TextBlock], word: &str) -> f64 {
    let at = blocks[0].text[..blocks[0].text.find(word).unwrap()]
        .chars()
        .count();
    let last = at + word.chars().count() - 1;
    let glyph = blocks[0]
        .rects
        .iter()
        .find(|g| g.chars.start == last)
        .unwrap();
    glyph.extent.max_x
}

/// Whether `a` and `b` are within 0.001 pt.
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

/// Text drawn in a text object of its own, from where the line before it
/// left the pen, closes up after a removal on that line as text in its
/// string does: no gap is left where the value was, and one space of the
/// two either side of it.
#[test]
fn a_removal_closes_up_text_positioned_after_it() {
    let line = "BT /F1 12 Tf 10 50 Td (Log into your Acme Dashboard) Tj ET";
    let x = pen_after(line);
    let content = format!("{line} BT /F1 12 Tf {x} 50 Td (.) Tj ET");
    let (before, out, after) = covered(content.as_bytes(), &[Detection::new(1, 14..18)]);
    assert!(!streams_of(&out.bytes()).contains("Acme"));
    assert_eq!(after[0].text, "Log into your Dashboard.");
    let moved = origin_of(&before, "Dashboard") - origin_of(&after, "Dashboard");
    assert!(moved > 0.0);
    assert!(near(
        origin_of(&before, ".") - origin_of(&after, "."),
        moved
    ));
    assert!(near(origin_of(&after, "."), end_of(&after, "Dashboard")));
}

/// A line drawn by several text objects and `Td`s closes up through each
/// of them, each keeping the gap before it: the line reads as if the value
/// had never been written, and the line below stays where it was.
#[test]
fn closing_up_carries_on_through_each_text_object_of_the_line() {
    let first = "BT /F1 12 Tf 10 50 Td (As a Acme for Startups) Tj ET";
    // A space on, the space left out, then exactly where the second
    // object ends.
    let x2 = pen_after("BT /F1 12 Tf 10 50 Td (As a Acme for Startups ) Tj ET");
    let second = format!("{first} BT /F1 12 Tf {x2} 50 Td (member, at ) Tj ET");
    let x3 = pen_after(&second);
    let content = format!(
        "{first} BT /F1 12 Tf 14 TL {x2} 50 Td (member, at ) Tj {} 0 Td (no cost) Tj \
         {} -14 Td (next row) Tj ET",
        x3 - x2,
        10.0 - x3,
    );
    let (before, _, after) = covered(content.as_bytes(), &[Detection::new(1, 5..9)]);
    assert_eq!(
        after[0].text,
        "As a for Startups member, at no cost next row"
    );
    let moved = origin_of(&before, "for") - origin_of(&after, "for");
    assert!(moved > 0.0);
    for word in ["member", "no cost"] {
        let shift = origin_of(&before, word) - origin_of(&after, word);
        assert!(near(shift, moved), "{word} moved {shift}, not {moved}");
    }
    let gap = |blocks: &[TextBlock]| origin_of(blocks, "member") - end_of(blocks, "Startups");
    assert!(near(gap(&before), gap(&after)));
    let gap = |blocks: &[TextBlock]| origin_of(blocks, "no cost") - end_of(blocks, "at");
    assert!(near(gap(&before), gap(&after)));
    assert!(near(origin_of(&before, "next"), origin_of(&after, "next")));
}

/// Words a `TJ` array spaces with numbers, as TeX spaces them, keep one
/// space after a removal between them: the word space before it is left,
/// and the one after it goes with it.
#[test]
fn words_spaced_by_numbers_keep_one_space() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td [(Call) -333 (Jane) -334 (today)] TJ ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(after[0].text, "Call today");
    assert!(near(
        origin_of(&after, "today"),
        end_of(&before, "Call") + 0.333 * 12.0
    ));
}

/// A word space a `TJ` number makes before a removed word goes with it
/// where the word before it was removed too, drawn by another operation,
/// so one space is left where both were.
#[test]
fn a_removal_drawn_by_two_operations_leaves_one_space() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call ) Tj (Jane) Tj [-250 (Roe) ( today)] TJ ET",
        &[Detection::new(1, 5..13)],
    );
    assert_eq!(before[0].text, "Call Jane Roe today");
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// A removal reaching past the end of the page's text takes no space with
/// it.
#[test]
fn a_removal_past_the_text_takes_no_space() {
    let (_, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call Jane) Tj ET",
        &[Detection::new(1, 5..9), Detection::new(1, 40..44)],
    );
    assert_eq!(after[0].text, "Call ");
}

/// A word space drawn as several numbers is one word space, kept before a
/// removed word as one number drawing it is.
#[test]
fn a_word_space_of_several_numbers_is_kept_whole() {
    for content in [
        &b"BT /F1 12 Tf 10 50 Td [(Call) -150 -150 (Jane today)] TJ ET"[..],
        &b"BT /F1 12 Tf 10 50 Td [(Call) -300 (Jane today)] TJ ET"[..],
    ] {
        let (before, _, after) = covered(content, &[Detection::new(1, 5..9)]);
        assert_eq!(after[0].text, "Call today");
        assert!(near(
            origin_of(&after, "today"),
            end_of(&before, "Call") + 0.3 * 12.0
        ));
    }
}

/// Text drawn after the CTM changes within a text object closes up as far
/// on the page as the text before it, whichever scale the removal was drawn
/// at: a removal before the change, and one after it followed by a line.
#[test]
fn text_scaled_within_a_text_object_closes_up_by_the_removal() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call Jane ) Tj 2 0 0 1 -63.352 0 cm (kept) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane kept");
    assert_eq!(after[0].text, "Call kept");
    assert!(near(origin_of(&after, "kept"), origin_of(&before, "Jane")));

    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call ) Tj 2 0 0 1 -34 0 cm (Jane ) Tj 53.352 0 Td (today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today");
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// Text the CTM moves away within a text object keeps its place, though
/// the text matrix it is drawn with carries the removal before it.
#[test]
fn text_moved_away_within_a_text_object_keeps_its_place() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call Jane ) Tj 1 0 0 1 200 0 cm (far) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert!(near(origin_of(&after, "far"), origin_of(&before, "far")));
}

/// Text drawn on another baseline between two runs of one line doesn't
/// stop the run after it closing up into the removal before it, whether
/// the space after the removal is a glyph or a gap.
#[test]
fn text_drawn_elsewhere_between_runs_of_a_line_closes_up() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call Jane ) Tj ET BT /F1 12 Tf 10 80 Td (Note) Tj ET \
          BT /F1 12 Tf 63.352 50 Td (today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane Note today");
    assert_eq!(after[0].text, "Call Note today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));

    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call) Tj ET BT /F1 12 Tf 33.664 50 Td (Jane) Tj ET \
          BT /F1 12 Tf 10 80 Td (Note) Tj ET BT /F1 12 Tf 62.68 50 Td (today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane Note today");
    assert_eq!(after[0].text, "Call Note today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// The blocks of a page drawing `content`, with a form `Fn` drawing
/// `form`, before and after redacting `detections`.
fn with_form(
    content: &[u8],
    form: &[u8],
    detections: &[Detection],
) -> (Vec<TextBlock>, Vec<TextBlock>) {
    let pdf = form_page(content, form);
    let before = pdf.read(Text).unwrap();
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections,
    })
    .unwrap();
    let after = edit.finish().unwrap().read(Text).unwrap();
    (before, after)
}

/// A page drawing `content`, with a form `Fn` drawing `form`.
fn form_page(content: &[u8], form: &[u8]) -> Pdf {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let form = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 300.into(), 100.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        form.to_vec(),
    );
    pdf.page(
        Page::new()
            .font("F1", font)
            .xobject("Fn", form)
            .content(content.to_vec())
            .size(300, 100),
    );
    Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf
}

/// A form drawn within a text object, its text elsewhere, leaves the line
/// it is drawn in to run on after it, and close up.
#[test]
fn a_form_drawn_within_a_line_leaves_it_to_close_up() {
    let (before, after) = with_form(
        b"BT /F1 12 Tf 10 50 Td (Call Jane ) Tj /Fn Do (now ) Tj 78.696 0 Td \
          (today) Tj ET",
        b"BT /F1 12 Tf 10 80 Td (Note) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane Note now today");
    assert_eq!(after[0].text, "Call Note now today");
    let closed = origin_of(&before, "now") - origin_of(&after, "now");
    assert!(near(closed, 2.446 * 12.0), "{closed}");
    assert!(near(
        origin_of(&before, "today") - origin_of(&after, "today"),
        closed
    ));
}

/// A line whose numbers move the pen before a form draws the text it runs
/// on from closes up with that text: the line takes up where the text
/// left off as its first glyph is drawn.
#[test]
fn a_line_moved_on_before_a_form_draws_the_text_before_it_closes_up() {
    let (before, after) = with_form(
        b"BT /F1 12 Tf 10 50 Td [-4446] TJ /Fn Do (today) Tj ET",
        b"BT /F1 12 Tf 10 50 Td (Call Jane ) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today");
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// A word space a number draws after a removal, the line run on from it
/// by text of its own, goes with the removal once: zeroed, and so no part
/// of the gap the text after it closes up.
#[test]
fn a_word_space_zeroed_after_a_removal_closes_up_once() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td [(Call Jane) -300] TJ ET \
          BT /F1 12 Tf 63.616 50 Td (today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today");
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// A word space a number draws after the last kept glyph of a line keeps
/// the text run on from it as far after that glyph as it was.
#[test]
fn a_word_space_kept_after_a_line_keeps_the_text_after_it_spaced() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td [(Call Jane) -300] TJ ET \
          BT /F1 12 Tf 63.616 50 Td (today) Tj ET",
        &[Detection::new(1, 0..4)],
    );
    assert_eq!(before[0].text, "Call Jane today");
    assert_eq!(after[0].text, "Jane today");
    assert!(near(origin_of(&after, "Jane"), origin_of(&before, "Call")));
    let gap = |blocks: &[TextBlock]| origin_of(blocks, "today") - end_of(blocks, "Jane");
    assert!(near(gap(&before), gap(&after)));
}

/// A number stretching the space glyph before a removal, however small,
/// is part of the one space left, so the text after the removal lands
/// where the removed value started.
#[test]
fn a_number_stretching_the_space_before_a_removal_stays() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td [(Call ) -10 (Jane ) -10 (today)] TJ ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today");
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// Text run on from a removal less than a space after it, as punctuation
/// is, closes up to where the removal started: the kern between them
/// goes with it.
#[test]
fn text_abutting_a_removal_closes_up_to_its_start() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call Jane) Tj ET \
          BT /F1 12 Tf 60.516 50 Td (.) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane.");
    assert_eq!(after[0].text, "Call .");
    assert!(near(origin_of(&after, "."), origin_of(&before, "Jane")));
}

/// A removal run on from text less than a space after it takes the gap
/// between them, so the space after the removal is the one left.
#[test]
fn a_removal_abutting_text_takes_the_gap_before_it() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call:) Tj ET \
          BT /F1 12 Tf 34.5 50 Td (Jane today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call:Jane today");
    assert_eq!(after[0].text, "Call: today");
    assert!(near(origin_of(&after, "today"), 34.0 + 3.336));
}

/// A number zeroed after a removal that backed the pen up moves no line
/// placed on its own: the text after keeps the space it had.
#[test]
fn a_number_backing_up_after_a_removal_moves_no_placed_line() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td [(Call:Jane) 556] TJ ET \
          BT /F1 12 Tf 63.352 50 Td (today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call:Jane today");
    assert_eq!(after[0].text, "Call: today");
    assert!(near(origin_of(&after, "today"), 34.0 + 3.336));
}

/// A word placed within the spaces the text before it ends with closes up
/// after a removal though a number moves the pen between those spaces: a
/// number draws nothing either.
#[test]
fn a_word_placed_within_spaces_a_number_parts_closes_up() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td [(Call ) -100 ( )] TJ ET \
          BT /F1 12 Tf 32.036 50 Td (Jane) Tj ET",
        &[Detection::new(1, 0..4)],
    );
    assert_eq!(before[0].text, "Call  Jane");
    // Back by `Call `, the space the removal takes, and the number after it.
    assert!(near(origin_of(&after, "Jane"), 32.036 - 24.0 - 1.2));
}

/// A removal that starts a line takes the space after it, so the line
/// starts where it did with the text after it.
#[test]
fn a_removal_starting_a_line_takes_the_space_after_it() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Jane went home) Tj ET",
        &[Detection::new(1, 0..4)],
    );
    assert_eq!(after[0].text, "went home");
    assert!(near(origin_of(&after, "went"), origin_of(&before, "Jane")));
}

/// Removals side by side, a space between them, leave one space where
/// they were, as one removal of both would.
#[test]
fn removals_side_by_side_leave_one_space() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call Jane Roe today) Tj ET",
        &[Detection::new(1, 5..9), Detection::new(1, 10..13)],
    );
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// A line drawn by one string closes up within it.
#[test]
fn a_line_of_one_string_closes_up() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (are covered by your Acme Startup credits) Tj ET",
        &[Detection::new(1, 20..24)],
    );
    assert_eq!(after[0].text, "are covered by your Startup credits");
    let moved = origin_of(&before, "Startup") - origin_of(&after, "Startup");
    let credits = origin_of(&before, "credits") - origin_of(&after, "credits");
    assert!(moved > 0.0 && near(moved, credits));
}

/// Text more than a word space on from the line before it starts a column,
/// whose place doesn't depend on that line: it stays where it was.
#[test]
fn a_column_after_a_removal_keeps_its_place() {
    let line = "BT /F1 12 Tf 10 50 Td (Name: Jane Roe) Tj ET";
    let x = pen_after(line) + 24.0;
    let content = format!("{line} BT /F1 12 Tf {x} 50 Td (Paid) Tj ET");
    let (before, _, after) = covered(content.as_bytes(), &[Detection::new(1, 6..14)]);
    assert_eq!(after[0].text, "Name: Paid");
    assert!(near(origin_of(&before, "Paid"), origin_of(&after, "Paid")));
}

/// Text drawn a little past the text before it, by a gap no space nor
/// spacing alike explains and no column lines up with, closes up after a
/// removal before it: an untagged document says nothing of whether a
/// layout placed it, and a gap left as it was measures the value. The
/// removal starts the line, so the gap after it goes with it.
#[test]
fn a_gap_no_column_explains_closes_up() {
    let first = "BT /F1 12 Tf 10 50 Td (Jane Roe) Tj ET";
    let x2 = pen_after(first) + 4.5;
    let second = format!("{first} BT /F1 12 Tf {x2} 50 Td (Boston) Tj ET");
    let x3 = pen_after(&second) + 7.0;
    let content = format!("{second} BT /F1 12 Tf {x3} 50 Td (Engineer) Tj ET");
    let (before, _, after) = covered(content.as_bytes(), &[Detection::new(1, 0..8)]);
    assert_eq!(after[0].text, "Boston Engineer");
    let removed = x2 - 10.0;
    for word in ["Boston", "Engineer"] {
        assert!(
            near(origin_of(&before, word) - removed, origin_of(&after, word)),
            "{word} did not close up"
        );
    }
}

/// The cells of a tagged table keep their places when a removal empties
/// the cell before them, however they are spaced: the tags say a table
/// placed them.
#[test]
fn a_tagged_cell_after_a_removal_keeps_its_place() {
    let first = "/TD <</MCID 0>> BDC BT /F1 12 Tf 10 50 Td (Jane Roe) Tj ET EMC";
    let x2 = pen_after(first) + 4.5;
    let second = format!("{first} /TD <</MCID 1>> BDC BT /F1 12 Tf {x2} 50 Td (Boston) Tj ET EMC");
    let x3 = pen_after(&second) + 7.0;
    let content =
        format!("{second} /Span <</MCID 2>> BDC BT /F1 12 Tf {x3} 50 Td (Engineer) Tj ET EMC");
    let elements = [
        Element {
            role: "Table",
            parent: None,
            mcids: &[],
        },
        Element {
            role: "TR",
            parent: Some(0),
            mcids: &[],
        },
        Element {
            role: "TD",
            parent: Some(1),
            mcids: &[0],
        },
        Element {
            role: "TD",
            parent: Some(1),
            mcids: &[1],
        },
        Element {
            role: "TD",
            parent: Some(1),
            mcids: &[],
        },
        Element {
            role: "P",
            parent: Some(4),
            mcids: &[],
        },
        Element {
            role: "Span",
            parent: Some(5),
            mcids: &[2],
        },
    ];
    let (before, _, after) = tagged(content.as_bytes(), &elements, &[Detection::new(1, 0..8)]);
    for cell in ["Boston", "Engineer"] {
        assert!(
            near(origin_of(&before, cell), origin_of(&after, cell)),
            "{cell} moved"
        );
    }
}

/// Text a tagged paragraph runs on in closes up after a removal before it,
/// however wide the gap it is drawn after: the tags say it flows, so a
/// gap justification stretches past what spacing alike would explain
/// measures nothing of the value. The gap after the removal goes with it,
/// and the one before it is left.
#[test]
fn a_tagged_paragraph_closes_up_across_a_wide_gap() {
    let first = "/P <</MCID 0>> BDC BT /F1 12 Tf 10 50 Td (Call) Tj ET EMC";
    let x2 = pen_after(first) + 20.0;
    let second = format!("{first} /Span <</MCID 1>> BDC BT /F1 12 Tf {x2} 50 Td (Jane) Tj ET EMC");
    let x3 = pen_after(&second) + 26.0;
    let content = format!("{second} /P <</MCID 2>> BDC BT /F1 12 Tf {x3} 50 Td (today) Tj ET EMC");
    let elements = [
        Element {
            role: "P",
            parent: None,
            mcids: &[0, 2],
        },
        Element {
            role: "Span",
            parent: Some(0),
            mcids: &[1],
        },
    ];
    let (before, _, after) = tagged(content.as_bytes(), &elements, &[Detection::new(1, 5..9)]);
    assert_eq!(after[0].text, "Call today");
    assert!(near(
        origin_of(&after, "today"),
        end_of(&before, "Call") + 20.0
    ));
}

/// A cell drawn flush after the cell before it keeps its place still when
/// it lines up with a cell on another row: they are a column's.
#[test]
fn a_cell_lined_up_with_another_row_keeps_its_place() {
    let first = "BT /F1 12 Tf 10 50 Td (Jane Roe) Tj ET";
    let x = pen_after(first);
    let content = format!(
        "{first} BT /F1 12 Tf {x} 50 Td (Boston) Tj ET \
         BT /F1 12 Tf 10 30 Td (Bo Li) Tj ET BT /F1 12 Tf {x} 30 Td (Austin) Tj ET"
    );
    let (before, _, after) = covered(content.as_bytes(), &[Detection::new(1, 0..8)]);
    for cell in ["Boston", "Austin"] {
        assert!(
            near(origin_of(&before, cell), origin_of(&after, cell)),
            "{cell} moved"
        );
    }
}

/// Words placed one by one, each a word space or so after the last, close
/// up after a removal though one lines up with a word placed so on another
/// row: a column's cells start further from the cells before them, and
/// words placed to a grid line up by chance.
#[test]
fn words_lined_up_by_chance_close_up() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call) Tj ET BT /F1 12 Tf 33.664 50 Td (Jane) Tj ET \
          BT /F1 12 Tf 63.88 50 Td (today) Tj ET \
          BT /F1 12 Tf 35.536 80 Td (Note) Tj ET BT /F1 12 Tf 63.88 80 Td (More) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today Note More");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
    assert!(near(origin_of(&after, "More"), origin_of(&before, "More")));
}

/// Words each drawn with the space after it and placed within the space
/// the word before them ends with, as a producer rounding positions places
/// them, close up after a removal: a space draws nothing for them to
/// overlap.
#[test]
fn words_placed_within_the_space_before_them_close_up() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call ) Tj ET BT /F1 12 Tf 31 50 Td (Jane ) Tj ET \
          BT /F1 12 Tf 57.5 50 Td (today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today");
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// Words placed a little above or below the baseline of the text before
/// them, as a producer rounding positions places them, close up after a
/// removal: the text reads as one line, so it closes up as one.
#[test]
fn words_off_the_baseline_by_rounding_close_up() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call ) Tj ET BT /F1 12 Tf 34 50.2 Td (Jane ) Tj ET \
          BT /F1 12 Tf 63.352 50 Td (today) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today");
    assert_eq!(after[0].text, "Call today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
}

/// Words placed each a little off where running text puts them, as a
/// producer rounding positions places them, close up after a removal
/// though each starts where a line starts elsewhere: running text crosses
/// where lines start by chance.
#[test]
fn words_placed_where_other_lines_start_close_up() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Call ) Tj ET BT /F1 12 Tf 33 50 Td (Jane ) Tj ET \
          BT /F1 12 Tf 63.352 50 Td (today) Tj ET BT /F1 12 Tf 33 80 Td (Note) Tj ET \
          BT /F1 12 Tf 63.352 110 Td (More) Tj ET",
        &[Detection::new(1, 5..9)],
    );
    assert_eq!(before[0].text, "Call Jane today Note More");
    assert_eq!(after[0].text, "Call today Note More");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Jane")));
    for word in ["Note", "More"] {
        assert!(near(origin_of(&before, word), origin_of(&after, word)));
    }
}

/// Words placed apart, each in a text object of its own, spaced alike by a
/// gap wider than a space, as word spacing or justification spaces them,
/// close up after a removal: the line keeps its spacing, the value's width
/// gone with the gap after it, so one gap is left where it was.
#[test]
fn words_spaced_alike_close_up() {
    let mut content = String::new();
    let mut x = 10.0;
    for word in ["Call", "Jane", "Roe", "today", "please"] {
        let object = format!("BT /F1 12 Tf {x} 50 Td ({word}) Tj ET ");
        x = pen_after(&format!("{content}{object}")) + 5.0;
        content.push_str(&object);
    }
    let (before, _, after) = covered(content.as_bytes(), &[Detection::new(1, 5..9)]);
    assert_eq!(after[0].text, "Call Roe today please");
    let moved = origin_of(&before, "Roe") - origin_of(&after, "Roe");
    assert!(moved > 0.0);
    for word in ["today", "please"] {
        let shift = origin_of(&before, word) - origin_of(&after, word);
        assert!(near(shift, moved), "{word} moved {shift}, not {moved}");
    }
    assert!(near(origin_of(&after, "Roe") - end_of(&after, "Call"), 5.0));
}

/// A removal of words placed apart takes the gaps between them too, so
/// one gap is left where they were, however many words they were.
#[test]
fn a_removal_of_words_placed_apart_leaves_one_gap() {
    let mut content = String::new();
    let mut x = 10.0;
    for word in ["Call", "Jane", "Roe", "today", "please"] {
        let object = format!("BT /F1 12 Tf {x} 50 Td ({word}) Tj ET ");
        x = pen_after(&format!("{content}{object}")) + 5.0;
        content.push_str(&object);
    }
    let (_, _, after) = covered(content.as_bytes(), &[Detection::new(1, 5..13)]);
    assert_eq!(after[0].text, "Call today please");
    assert!(near(
        origin_of(&after, "today") - end_of(&after, "Call"),
        5.0
    ));
}

/// A cover in a text object after a removal on its line moves as the text
/// closes up, and its box with it.
#[test]
fn a_box_moves_with_text_positioned_after_a_removal() {
    let line = "BT /F1 24 Tf 20 60 Td (Call Jane Roe) Tj ET";
    let x = pen_after(line);
    let content = format!("{line} BT /F1 24 Tf {x} 60 Td ( at Acme) Tj ET");
    let (before, out, after) = covered(
        content.as_bytes(),
        &[
            Detection::new(1, 5..9),
            Detection::new(1, 17..21).covering(Color::BLACK),
        ],
    );
    assert_eq!(&before[0].text[17..21], "Acme");
    let moved = origin_of(&before, "at") - origin_of(&after, "at");
    assert!(moved > 0.0);
    box_over_gap(&before, &out, &after, 17..21, moved);
}

/// A form whose line closes up after a removal on one page, but not on
/// another drawing it, can't take the one number that would close it up:
/// the redaction is refused.
#[test]
fn a_form_closing_up_unlike_on_another_page_is_refused() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let form = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 300.into(), 100.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        b"BT /F1 12 Tf 39.352 50 Td (Roe) Tj ET".to_vec(),
    );
    let name = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 300.into(), 100.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        b"BT /F1 12 Tf 10 50 Td (Jane ) Tj ET".to_vec(),
    );
    for content in [b"/Fn Do /Fm Do".to_vec(), b"/Fm Do".to_vec()] {
        pdf.page(
            Page::new()
                .xobject("Fn", name)
                .xobject("Fm", form)
                .content(content)
                .size(300, 100),
        );
    }
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    let gap = blocks[0].rects[4].extent.max_x;
    assert!(near(gap, 39.352), "{gap}");
    let error = pdf
        .edit()
        .redact(TextRedaction {
            source: &pdf,
            blocks: &blocks,
            detections: &[Detection::new(1, 0..4)],
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction);
}

/// The characters of the `nth` (from 0) `value` in the first page's text.
fn chars_of(blocks: &[TextBlock], value: &str, nth: usize) -> Range<usize> {
    let text = &blocks[0].text;
    let at = text.match_indices(value).nth(nth).unwrap().0;
    let start = text[..at].chars().count();
    start..start + value.chars().count()
}

/// In a letter Chrome printed, text after a removal closes up along its
/// line, across a change of font, to where the removed name started, as
/// if it had never been written, while the cells of its table keep their
/// places, though a removal empties the cell before them.
#[test]
fn a_chrome_letter_closes_up_text_and_keeps_its_table() {
    let bytes = include_bytes!("../../../testdata/corpus/chrome-letter.pdf");
    let pdf = Pdf::open(bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    let detections = [
        Detection::new(1, chars_of(&before, "Jane Roe", 1)),
        Detection::new(
            1,
            chars_of(&before, "Transfer to J. Roe, sort code 40-12-76", 0),
        ),
        Detection::new(1, chars_of(&before, "2026-02-19", 0)),
    ];
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &detections,
    })
    .unwrap();
    let out = edit.finish().unwrap();
    out.read(Check::default()).unwrap();
    let after = out.read(Text).unwrap();
    let moved = |word| origin_of(&before, word) - origin_of(&after, word);
    let name = chars_of(&before, "Jane Roe", 1).start;
    let name = before[0]
        .rects
        .iter()
        .find(|glyph| glyph.chars.start == name)
        .unwrap()
        .transform
        .origin()
        .x;
    assert!(near(origin_of(&after, "(customer"), name));
    for cell in [
        "Date",
        "Description",
        "Amount",
        "-312.50",
        "Refund:",
        "+48.00",
    ] {
        assert!(near(moved(cell), 0.0), "{cell} moved {}", moved(cell));
    }
}

/// A covered glyph in a form two pages draw is deleted on both, so both
/// draw a box over it, though only one page's text was detected.
#[test]
fn a_covered_form_is_boxed_on_every_page_drawing_it() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let form = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        b"BT /F1 12 Tf 10 50 Td (Jane Roe) Tj ET".to_vec(),
    );
    for _ in 0..2 {
        pdf.page(
            Page::new()
                .xobject("Fm", form)
                .content(b"/Fm Do".to_vec())
                .size(200, 100),
        );
    }
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &blocks,
        detections: &[Detection::new(1, 0..4).covering(Color::BLACK)],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    out.read(Check::default()).unwrap();
    assert_eq!(boxes(&out, 1).len(), 1);
    assert_eq!(boxes(&out, 2).len(), 1);
}

/// A form's covered glyph gets one `TJ` number, written into the form, so a
/// page drawing it with other spacing would move the text after it: the
/// redaction is refused.
#[test]
fn a_form_spaced_unlike_on_another_page_is_refused() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let form = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        b"BT /F1 12 Tf 10 50 Td (Jane Roe) Tj ET".to_vec(),
    );
    for content in [b"/Fm Do".to_vec(), b"2 Tc /Fm Do".to_vec()] {
        pdf.page(
            Page::new()
                .xobject("Fm", form)
                .content(content)
                .size(200, 100),
        );
    }
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    let error = pdf
        .edit()
        .redact(TextRedaction {
            source: &pdf,
            blocks: &blocks,
            detections: &[Detection::new(1, 0..4).covering(Color::BLACK)],
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction);
}

/// A glyph both removed and covered is removed: it closes up, and no box is
/// drawn over where it was.
#[test]
fn a_glyph_removed_and_covered_is_removed_without_a_box() {
    let (_, out, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Jane Roe) Tj ET",
        &[
            Detection::new(1, 0..4),
            Detection::new(1, 0..4).covering(Color::BLACK),
        ],
    );
    assert!(!streams_of(&out.bytes()).contains("Jane"));
    assert_eq!(after[0].text.trim(), "Roe");
    assert!(boxes(&out, 1).is_empty());
}

/// A form that selects no font of its own decodes its bytes in the font
/// each page drawing it selects: one glyph's bytes on one page can be two
/// glyphs on another, and cutting one of those would split the other, so
/// the deletion is refused.
#[test]
fn a_form_decoded_unlike_on_another_page_is_refused() {
    let mut pdf = DocBuilder::with_version("1.5");
    let helvetica = pdf.add(type1("Helvetica"));
    let to_unicode = pdf.add(Stream::new(
        Dictionary::new(),
        to_unicode_cmap(&["<0000> <FFFF>"], &["<4142> <004A>"], &[]),
    ));
    let wide = pdf.add(dictionary! {
        "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "X",
        "Encoding" => "Identity-H",
        "ToUnicode" => to_unicode,
        "DescendantFonts" => vec![Object::Dictionary(dictionary! {
            "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => "X", "DW" => 600,
            "FontDescriptor" => dictionary! {
                "Type" => "FontDescriptor", "FontName" => "X", "Flags" => 32,
                "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 800.into()],
                "ItalicAngle" => 0, "Ascent" => 800, "Descent" => -200,
                "CapHeight" => 700, "StemV" => 80,
            },
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal("Identity"),
                "Supplement" => 0,
            },
        })],
    });
    let form = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Resources" => dictionary! {},
        },
        b"BT 10 50 Td <4142> Tj ET".to_vec(),
    );
    for font in [helvetica, wide] {
        pdf.page(
            Page::new()
                .font("F1", font)
                .xobject("Fm", form)
                .content(b"BT /F1 12 Tf ET /Fm Do".to_vec())
                .size(200, 100),
        );
    }
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    assert_eq!(blocks[0].text.trim(), "AB");
    assert_eq!(blocks[1].text.trim(), "J");
    let error = pdf
        .edit()
        .redact(TextRedaction {
            source: &pdf,
            blocks: &blocks,
            detections: &[Detection::new(1, 0..1)],
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction);
}

/// The operators of the page `number` of `pdf`, in order.
fn operators(pdf: &Pdf, number: u32) -> Vec<String> {
    let id = pdf.doc().get_pages()[&number];
    let content = Content::decode(&pdf.doc().get_page_content(id)).unwrap();
    content
        .operations
        .into_iter()
        .map(|op| op.operator)
        .collect()
}

/// Text in a clipping render mode clips what follows its `ET` to its
/// outlines. Deleting all of it leaves the clip nothing to clip to, so an
/// empty clip follows its `ET`, and the fill after it still paints nothing;
/// deleting part of it leaves the rest to clip to.
#[test]
fn deleting_all_clipping_text_clips_to_nothing() {
    let content = b"BT /F1 12 Tf 7 Tr 10 50 Td (Jane) Tj ET 0 0 200 100 re f";
    let clip_after_et = |detections: &[Detection]| {
        let (_, out, _) = covered(content, detections);
        let ops = operators(&out, 1);
        let et = ops.iter().position(|op| op == "ET").unwrap();
        ops.get(et + 1..et + 4) == Some(&["re".to_owned(), "W".to_owned(), "n".to_owned()][..])
    };
    assert!(clip_after_et(&[Detection::new(1, 0..4)]));
    assert!(clip_after_et(&[
        Detection::new(1, 0..4).covering(Color::BLACK)
    ]));
    assert!(!clip_after_et(&[Detection::new(1, 0..2)]));
}

/// A glyph both removed and covered is removed, so it needs no `TJ` number:
/// at font size 0, where no number spaces it, the removal still goes
/// through.
#[test]
fn a_removal_needs_no_number_where_it_wins_over_a_cover() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(b"BT /F1 0 Tf 10 50 Td (Jane) Tj ET".to_vec())
            .size(100, 100),
    );
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &blocks,
        detections: &[
            Detection::new(1, 0..4),
            Detection::new(1, 1..2).covering(Color::BLACK),
        ],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    assert!(!streams_of(&out.bytes()).contains("Jane"));
}

/// Text at font size 0 has no `TJ` number for its advance, so it can't be
/// covered in place, and the redaction is refused.
#[test]
fn text_no_number_spaces_is_refused() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(b"BT /F1 0 Tf 10 50 Td (Jane) Tj ET".to_vec())
            .size(100, 100),
    );
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    let error = pdf
        .edit()
        .redact(TextRedaction {
            source: &pdf,
            blocks: &blocks,
            detections: &[Detection::new(1, 0..4).covering(Color::BLACK)],
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction);
}

/// Find and delete the text a tiling pattern of `/PatternType` `kind`
/// draws, the page selecting it `selections` times.
fn tiling_text(kind: Object, selections: usize) {
    let bytes = tiling_document(
        kind,
        b"/Pattern cs /P0 scn 0 0 100 100 re f\n".repeat(selections),
    );
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    assert_eq!(blocks[0].text.trim_end(), "Jane Roe");
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &blocks,
        detections: &[Detection::new(1, 0..8)],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    assert!(!streams_of(&out.bytes()).contains("Jane Roe"));
    out.read(Check::default()).unwrap();
}

/// Text a soft mask's group draws shows wherever the mask lets later
/// painting through, so it is read and deleted like the page's own.
#[test]
fn text_in_a_soft_mask_group_is_found_and_deleted() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let group = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Group" => dictionary! { "S" => "Transparency", "CS" => "DeviceGray" },
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        b"BT /F1 12 Tf 10 100 Td (Jane Roe) Tj ET".to_vec(),
    );
    let state = pdf.add(dictionary! {
        "Type" => "ExtGState",
        "SMask" => dictionary! { "Type" => "Mask", "S" => "Luminosity", "G" => group },
    });
    pdf.page(
        Page::new()
            .resource("ExtGState", "GS1", state)
            .content(b"/GS1 gs 0 0 200 200 re f".to_vec())
            .size(200, 200),
    );
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    assert_eq!(blocks[0].text.trim(), "Jane Roe");
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &blocks,
        detections: &[Detection::new(1, 0..8)],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    assert!(!streams_of(&out.bytes()).contains("Jane Roe"));
    out.read(Check::default()).unwrap();
}

/// A soft mask's text is read apart from the page's: a value the page draws
/// across the state that sets the mask stays whole.
#[test]
fn soft_mask_text_falls_outside_the_page_text() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let group = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Group" => dictionary! { "S" => "Transparency", "CS" => "DeviceGray" },
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        b"BT /F1 12 Tf 10 50 Td (Jane Roe) Tj ET".to_vec(),
    );
    let state = pdf.add(dictionary! {
        "Type" => "ExtGState",
        "SMask" => dictionary! { "Type" => "Mask", "S" => "Luminosity", "G" => group },
    });
    pdf.page(
        Page::new()
            .font("F1", font)
            .resource("ExtGState", "GS1", state)
            .content(b"BT /F1 12 Tf 10 100 Td (alice@) Tj /GS1 gs (example.com) Tj ET".to_vec())
            .size(200, 200),
    );
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let text = &pdf.read(Text).unwrap()[0].text;
    assert!(text.contains("alice@example.com"), "{text:?}");
    assert!(text.contains("Jane Roe"), "{text:?}");
}

/// A soft mask a tiling pattern's cell sets draws in that cell, so its text
/// shows on every tile the pattern paints.
#[test]
fn a_soft_mask_set_in_a_pattern_shows_on_its_tiles() {
    let rects = |area: &[u8]| {
        let mut pdf = DocBuilder::with_version("1.5");
        let font = pdf.add(type1("Helvetica"));
        let group = pdf.form(
            dictionary! {
                "BBox" => vec![0.into(), 0.into(), 50.into(), 20.into()],
                "Group" => dictionary! { "S" => "Transparency", "CS" => "DeviceGray" },
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            },
            b"BT /F1 8 Tf 2 5 Td (Jane) Tj ET".to_vec(),
        );
        let state = pdf.add(dictionary! {
            "Type" => "ExtGState",
            "SMask" => dictionary! { "Type" => "Mask", "S" => "Luminosity", "G" => group },
        });
        let pattern = pdf.stream(
            dictionary! {
                "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
                "BBox" => vec![0.into(), 0.into(), 50.into(), 20.into()],
                "XStep" => 50, "YStep" => 20,
                "Resources" => dictionary! { "ExtGState" => dictionary! { "GS1" => state } },
            },
            b"/GS1 gs 0 0 50 20 re f".to_vec(),
        );
        pdf.page(
            Page::new()
                .resource("Pattern", "P0", pattern)
                .content([b"/Pattern cs /P0 scn ".as_slice(), area].concat())
                .size(200, 200),
        );
        let pdf = Pdf::open(&pdf.bytes())
            .unwrap()
            .read(Rebuild::default())
            .unwrap()
            .pdf;
        pdf.read(Text).unwrap().remove(0).rects
    };
    let one = rects(b"0 0 50 20 re f");
    assert!(!one.is_empty());
    let four = rects(b"0 0 100 40 re f");
    assert_eq!(four.len(), 4 * one.len());
}

/// A one-page document drawing `content`, its `/F1` Helvetica, its `/P0` a
/// tiling pattern of `/PatternType` `kind` showing "Jane Roe", its `/Q0` a
/// pattern of the same cell filled with `/P0`, its `/Fm` a form filling
/// that cell with whatever it is drawn with, and its `/Fs` a form filling
/// it with `/P0`, and its `/Fo` a form filling outside its `/BBox`; its
/// `/F2` a Helvetica with widths, its `/Sm` a stencil mask, its `/G0` a
/// pattern of tiny tiles drawing no text, and its `/Clear` a graphics state
/// painting nothing.
fn tiling_document(kind: Object, content: Vec<u8>) -> Vec<u8> {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    let cell = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Tj", vec![Object::string_literal("Jane Roe")]),
            Operation::new("ET", vec![]),
        ],
    };
    let pattern = pdf.add(Stream::new(
        dictionary! {
            "Type" => "Pattern", "PatternType" => kind, "PaintType" => 1, "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), 50.into(), 20.into()],
            "XStep" => 50, "YStep" => 20,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        },
        cell.encode().unwrap(),
    ));
    let cell_box = || vec![0.into(), 0.into(), 50.into(), 20.into()];
    let filled = pdf.add(Stream::new(
        dictionary! {
            "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
            "BBox" => cell_box(), "XStep" => 50, "YStep" => 20,
            "Resources" => dictionary! { "Pattern" => dictionary! { "P0" => pattern } },
        },
        b"/Pattern cs /P0 scn 0 0 50 20 re f".to_vec(),
    ));
    let form = |pdf: &mut DocBuilder, content: &[u8]| {
        pdf.add(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "BBox" => cell_box(),
                "Resources" => dictionary! { "Pattern" => dictionary! { "P0" => pattern } },
            },
            content.to_vec(),
        ))
    };
    let fills = form(&mut pdf, b"0 0 50 20 re f");
    let selects = form(&mut pdf, b"/Pattern cs /P0 scn 0 0 50 20 re f");
    let outside = form(&mut pdf, b"0 40 50 20 re f");
    let wide = pdf.add(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        "FirstChar" => 32, "LastChar" => 126,
        "Widths" => vec![Object::Integer(500); 95],
    });
    let stencil = pdf.add(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1,
            "ImageMask" => true,
        },
        vec![0],
    ));
    let hatch = pdf.add(Stream::new(
        dictionary! {
            "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), Object::Real(0.01), Object::Real(0.01)],
            "XStep" => Object::Real(0.01), "YStep" => Object::Real(0.01),
            "Resources" => dictionary! {},
        },
        b"0 0 0.005 0.005 re f".to_vec(),
    ));
    pdf.page(
        Page::new()
            .resources(dictionary! {
                "Font" => dictionary! { "F1" => font, "F2" => wide },
                "Pattern" => dictionary! { "P0" => pattern, "Q0" => filled, "G0" => hatch },
                "XObject" => dictionary! {
                    "Fm" => fills, "Fs" => selects, "Fo" => outside, "Sm" => stencil,
                },
                "ExtGState" => dictionary! { "Clear" => dictionary! { "ca" => 0, "CA" => 0 } },
            })
            .content(content)
            .size(100, 100),
    );
    pdf.bytes()
}

/// The streams a deletion rewrites, the page's content and the font's
/// `/ToUnicode` CMap, are stored compressed, as the rebuild stores them, so
/// redacting a page doesn't grow the file.
#[test]
fn rewritten_streams_stay_compressed() {
    let mut pdf = DocBuilder::with_version("1.5");
    let cmap = pdf.add(Stream::new(
        dictionary! {},
        to_unicode_cmap(&["<00> <FF>"], &["<4A> <004A>"], &[]),
    ));
    let mut font = type1("Helvetica");
    font.set("ToUnicode", cmap);
    let font = pdf.add(font);
    let content = format!("BT /F1 12 Tf (J) Tj {}ET", "(public text) Tj ".repeat(50));
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(content.into_bytes())
            .size(100, 100),
    );
    let bytes = pdf.bytes();
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &blocks,
        detections: &[Detection::new(1, 0..1)],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    let doc = out.doc();
    let page = doc.get_pages()[&1];
    let compressed = |id: ObjectId| {
        doc.get_object(id)
            .and_then(Object::as_stream)
            .is_ok_and(|stream| stream.is_compressed())
    };
    assert!(doc.get_page_contents(page).into_iter().all(compressed));
    let cmap = doc
        .objects
        .values()
        .filter_map(|object| object.as_dict().ok())
        .find_map(|font| font.get(b"ToUnicode").ok()?.as_reference().ok())
        .unwrap();
    assert!(compressed(cmap));
}

/// Deleting the only glyph a font's `/ToUnicode` maps leaves a CMap of no
/// code, which the output still reads and passes the check with.
#[test]
fn deleting_the_only_mapped_glyph_leaves_a_readable_cmap() {
    let mut pdf = DocBuilder::with_version("1.5");
    let cmap = pdf.add(Stream::new(
        dictionary! {},
        to_unicode_cmap(&["<00> <FF>"], &["<4A> <004A>"], &[]),
    ));
    let mut font = type1("Helvetica");
    font.set("ToUnicode", cmap);
    let font = pdf.add(font);
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(b"BT /F1 12 Tf (J) Tj ET".to_vec())
            .size(100, 100),
    );
    let bytes = pdf.bytes();
    let pdf = Pdf::open(&bytes)
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let blocks = pdf.read(Text).unwrap();
    assert_eq!(blocks[0].text, "J");
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &blocks,
        detections: &[Detection::new(1, 0..1)],
    })
    .unwrap();
    let out = edit.finish().unwrap();
    out.read(Check::default()).unwrap();
    assert!(out.read(Text).unwrap()[0].text.is_empty());
    let doc = out.doc();
    let cmap = doc
        .objects
        .values()
        .filter_map(|object| object.as_dict().ok())
        .find_map(|font| font.get(b"ToUnicode").ok())
        .and_then(|cmap| doc.get_object(cmap.as_reference().ok()?).ok())
        .and_then(|cmap| cmap.as_stream().ok())
        .and_then(|cmap| cmap.decompressed_content().ok())
        .map(|cmap| String::from_utf8_lossy(&cmap).to_ascii_uppercase())
        .unwrap();
    assert!(cmap.contains("BEGINCODESPACERANGE"), "{cmap}");
    assert!(!cmap.contains("<4A>"), "{cmap}");
}

/// A stream another redaction changed no longer holds the glyphs where the
/// text was read, so deleting from it is refused rather than writing the
/// read bytes back over the change.
#[test]
fn a_stream_changed_since_its_text_was_read_is_refused() {
    let mut pdf = DocBuilder::with_version("1.5");
    let font = pdf.add(type1("Helvetica"));
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(b"BT /F1 12 Tf (Jane Roe) Tj ET".to_vec())
            .size(100, 100),
    );
    let (doc, pages) = pdf.finish();
    let page = pages[0];
    let pdf = Edit::of(doc).finish().unwrap();
    let blocks = pdf.read(Text).unwrap();

    let mut edit = pdf.edit();
    edit.doc_mut()
        .change_page_content(page, b"BT /F1 12 Tf (Jane) Tj ET".to_vec())
        .unwrap();
    let error = edit
        .redact(TextRedaction {
            source: &pdf,
            blocks: &blocks,
            detections: &[Detection::new(1, 0..4)],
        })
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction);
}

/// Three lines of the same words in a different order, Helvetica at 10, so
/// they end level, as a justified paragraph's lines do, the second
/// `abc de fgh ij`, starting at character 14.
const JUSTIFIED: &[u8] = b"BT /F1 10 Tf 20 80 Td (de fgh ij abc) Tj 0 -12 Td (abc de fgh ij) Tj \
    0 -12 Td (fgh ij abc de) Tj ET";

/// The origin of the glyph drawing character `at` of the first page.
fn origin_at(blocks: &[TextBlock], at: usize) -> Point {
    glyph_at(blocks, at).transform.origin()
}

/// The x at which the glyph drawing character `at` of the first page ends.
fn end_at(blocks: &[TextBlock], at: usize) -> f64 {
    glyph_at(blocks, at).extent.max_x
}

/// The glyph drawing character `at` of the first page.
fn glyph_at(blocks: &[TextBlock], at: usize) -> &GlyphRect {
    blocks[0]
        .rects
        .iter()
        .find(|glyph| glyph.chars.start == at)
        .unwrap()
}

/// A removal from a line ending level with the lines around it, as justified
/// text does, stretches the spaces left between its words alike, so it still
/// ends where it did and its end says nothing of how wide the removal was.
#[test]
fn a_justified_line_stretches_to_end_where_it_did() {
    let (before, _, after) = covered(JUSTIFIED, &[Detection::new(1, 18..20)]);
    assert_eq!(&before[0].text[14..27], "abc de fgh ij");
    // `abc fgh ij` is read after, at characters 14 to 23.
    assert_eq!(&after[0].text[14..24], "abc fgh ij");
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    assert!(near(end_at(&before, 26), end_at(&after, 23)));
    let first = origin_at(&after, 18).x - end_at(&after, 16);
    let second = origin_at(&after, 22).x - end_at(&after, 20);
    let space = origin_at(&before, 18).x - end_at(&before, 16);
    assert!(
        near(first, second) && first > space,
        "{first} {second} {space}"
    );
    assert!(same_origins(
        &origins_outside(&before, 14..27),
        &origins_outside(&after, 14..24)
    ));
}

/// A line ending level with only one other line near it ends where its text
/// does: a ragged line seldom ends level with two others by chance.
#[test]
fn a_line_level_with_one_other_closes_up() {
    let (before, _, after) = covered(
        b"BT /F1 10 Tf 20 80 Td (de fgh ij abc) Tj 0 -12 Td (abc de fgh ij) Tj ET",
        &[Detection::new(1, 18..20)],
    );
    let closed = origin_at(&before, 22).x - origin_at(&before, 18).x;
    let moved = origin_at(&before, 22).x - origin_at(&after, 18).x;
    assert!((moved - closed).abs() < 1e-3, "{moved} {closed}");
}

/// A removal before a leader stretches the spaces between its dots alike,
/// so it still reaches the page number it leads to.
#[test]
fn a_leader_still_reaches_its_tab_stop() {
    let (before, _, after) = covered(
        b"BT /F1 10 Tf 20 60 Td (Intro de ..........) Tj 200 0 Td (5) Tj ET",
        &[Detection::new(1, 6..8)],
    );
    assert_eq!(before[0].text, "Intro de .......... 5");
    assert_eq!(after[0].text, "Intro .......... 5");
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    assert!(near(end_at(&before, 18), end_at(&after, 15)));
    assert!(near(origin_at(&before, 20).x, origin_at(&after, 17).x));
    assert!(near(origin_at(&before, 0).x, origin_at(&after, 0).x));
    let gaps: Vec<f64> = (7..15)
        .map(|at| origin_at(&after, at).x - origin_at(&after, at - 1).x)
        .collect();
    assert!(
        gaps.windows(2).all(|pair| near(pair[0], pair[1])),
        "{gaps:?}"
    );
}

/// A box over text on a stretched line moves with it, to where the text
/// lands removed alone.
#[test]
fn a_box_moves_with_a_stretched_line() {
    let (_, _, removed) = covered(JUSTIFIED, &[Detection::new(1, 18..20)]);
    let (before, out, after) = covered(
        JUSTIFIED,
        &[
            Detection::new(1, 18..20),
            Detection::new(1, 21..24).covering(Color::BLACK),
        ],
    );
    let moved = origin_at(&before, 21).x - origin_at(&removed, 18).x;
    assert!(moved > 0.0);
    box_over_gap(&before, &out, &after, 21..24, moved);
}

/// A line a layout placed takes nothing from a removal ending the line
/// before it on its baseline: the number before its own removed first word
/// keeps its place.
#[test]
fn a_placed_line_keeps_its_lead_after_a_removal_before_it() {
    let (before, _, after) = covered(
        b"BT /F1 12 Tf 10 50 Td (Jane Doe) Tj ET \
          BT /F1 12 Tf 150 50 Td [-300 (Roe today)] TJ ET",
        &[Detection::new(1, 5..8), Detection::new(1, 9..13)],
    );
    assert_eq!(before[0].text, "Jane Doe Roe today");
    assert_eq!(after[0].text, "Jane today");
    assert!(near(origin_of(&after, "today"), origin_of(&before, "Roe")));
}

/// A form drawn twice, once among level lines and once on its own, can't
/// stretch the one without the other: a number written into it would
/// stretch both.
#[test]
fn a_form_stretched_in_one_drawing_only_is_refused() {
    let pdf = form_page(
        b"BT /F1 10 Tf 20 80 Td (de fgh ij abc) Tj ET q 1 0 0 1 20 68 cm /Fn Do Q \
          BT /F1 10 Tf 20 56 Td (fgh ij abc de) Tj ET q 1 0 0 1 150 10 cm /Fn Do Q",
        b"BT /F1 10 Tf 0 0 Td (abc de fgh ij) Tj ET",
    );
    let before = pdf.read(Text).unwrap();
    let at = before[0].text.find("abc de").unwrap() + 4;
    let mut edit = pdf.edit();
    let refused = edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &[Detection::new(1, at..at + 3)],
    });
    let error = refused.expect_err("a stretch only one drawing takes");
    assert!(
        error.to_string().contains("stretching differently"),
        "{error}"
    );
}

/// A glyph that draws a space and text past it, as a `/ToUnicode` CMap may
/// map one, isn't taken as the space after a removal: the text it draws
/// stays.
#[test]
fn a_glyph_drawing_a_space_and_more_keeps_its_text() {
    let mut pdf = DocBuilder::with_version("1.5");
    let cmap = pdf.add(Stream::new(
        dictionary! {},
        to_unicode_cmap(&["<00> <FF>"], &["<7E> <00200074>"], &[]),
    ));
    let mut font = type1("Helvetica");
    font.set("ToUnicode", cmap);
    let font = pdf.add(font);
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(b"BT /F1 12 Tf 10 50 Td (Call Jane~oday) Tj ET".to_vec())
            .size(300, 100),
    );
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    assert_eq!(before[0].text, "Call Jane today");
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &[Detection::new(1, 5..9)],
    })
    .unwrap();
    let after = edit.finish().unwrap().read(Text).unwrap();
    assert_eq!(after[0].text, "Call  today");
}

/// A form stretched on one page can't take a number another page, decoding
/// its bytes in a font of its own, would write inside a glyph.
#[test]
fn a_form_stretched_inside_another_pages_glyph_is_refused() {
    let mut pdf = DocBuilder::with_version("1.5");
    let helvetica = pdf.add(type1("Helvetica"));
    let to_unicode = pdf.add(Stream::new(
        Dictionary::new(),
        to_unicode_cmap(&["<0000> <FFFF>"], &[], &["<2000> <7FFF> <4E00>"]),
    ));
    let wide = pdf.add(dictionary! {
        "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "X",
        "Encoding" => "Identity-H",
        "ToUnicode" => to_unicode,
        "DescendantFonts" => vec![Object::Dictionary(dictionary! {
            "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => "X", "DW" => 600,
            "FontDescriptor" => dictionary! {
                "Type" => "FontDescriptor", "FontName" => "X", "Flags" => 32,
                "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 800.into()],
                "ItalicAngle" => 0, "Ascent" => 800, "Descent" => -200,
                "CapHeight" => 700, "StemV" => 80,
            },
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal("Identity"),
                "Supplement" => 0,
            },
        })],
    });
    let form = pdf.form(
        dictionary! {
            "BBox" => vec![0.into(), 0.into(), 300.into(), 100.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F2" => helvetica } },
        },
        b"BT 0 0 Td (ab cde) Tj /F2 10 Tf ( xyz) Tj ET".to_vec(),
    );
    pdf.page(
        Page::new()
            .font("F1", helvetica)
            .xobject("Fn", form)
            .content(
                b"BT /F1 10 Tf 20 80 Td (cde ab xyz) Tj ET q 1 0 0 1 20 68 cm /Fn Do Q \
                  BT /F1 10 Tf 20 56 Td (xyz cde ab) Tj ET"
                    .to_vec(),
            )
            .size(300, 100),
    );
    pdf.page(
        Page::new()
            .font("F1", wide)
            .xobject("Fn", form)
            .content(b"BT /F1 10 Tf ET /Fn Do".to_vec())
            .size(300, 100),
    );
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    let at = before[0].text.find("ab cde xyz").unwrap() + 7;
    let mut edit = pdf.edit();
    let refused = edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &[Detection::new(1, at..at + 3)],
    });
    let error = refused.expect_err("a stretch inside another page's glyph");
    assert!(error.to_string().contains("can't close up"), "{error}");
}

/// A line running on from a glyph that draws a space and text after it, as
/// a `/ToUnicode` CMap may map one, has no space before it: the space after
/// a removal at its start stays.
#[test]
fn a_removal_after_a_glyph_ending_in_text_keeps_its_space() {
    let mut pdf = DocBuilder::with_version("1.5");
    let cmap = pdf.add(Stream::new(
        dictionary! {},
        to_unicode_cmap(&["<00> <FF>"], &["<7E> <00200078>"], &[]),
    ));
    let mut font = type1("Helvetica");
    font.set("ToUnicode", cmap);
    let font = pdf.add(font);
    pdf.page(
        Page::new()
            .font("F1", font)
            .content(
                b"BT /F1 12 Tf 10 50 Td (Call~) Tj ET BT /F1 12 Tf 37.672 50 Td (Jane today) Tj ET"
                    .to_vec(),
            )
            .size(300, 100),
    );
    let pdf = Pdf::open(&pdf.bytes())
        .unwrap()
        .read(Rebuild::default())
        .unwrap()
        .pdf;
    let before = pdf.read(Text).unwrap();
    assert_eq!(before[0].text, "Call xJane today");
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: &pdf,
        blocks: &before,
        detections: &[Detection::new(1, 6..10)],
    })
    .unwrap();
    let after = edit.finish().unwrap().read(Text).unwrap();
    assert_eq!(after[0].text, "Call x today");
}
