//! The PDF body [`Stream<Text>`]: yields each page's text as a chunk and records
//! per-page redactions onto the shared [`PdfState`].

use std::ops::Range;

use elide_codec::Stream;
use elide_codec::string::ContiguousSpan;
use elide_core::modality::text::{Marked, Text, TextData, TextLocation, TextReplacement};
use elide_core::modality::{Chunk, DataReader, DataWriter, ModalityLocation};
use elide_core::primitive::UnitBoundingBox;
use elide_core::redaction::Redactions;
use elide_core::{Component, Error, Result};

use super::page_number;
use super::state::{PdfState, Span};

/// The whole of a page, as a rendered rectangle.
const WHOLE_PAGE: UnitBoundingBox = UnitBoundingBox::new(0.0, 0.0, 1.0, 1.0);

/// The body [`Stream<Text>`] of a PDF: yields each page's text as a chunk and
/// records per-page redactions onto the shared [`PdfState`], which the
/// [`PdfDocument`](super::document::PdfDocument) applies on encode.
#[derive(Component)]
#[component(name = "elide.document.pdf")]
pub(super) struct PdfStream {
    pub(super) state: PdfState,
}

impl Stream<Text> for PdfStream {
    fn chunks(&self) -> Result<Vec<Chunk<Text>>> {
        // One chunk per page, each addressed in its *own* page-local byte space
        // (`0..len`). A whole-page rendered anchor carries which page the chunk
        // is on (so `lift` and redaction know it) without a document-wide offset;
        // detection runs per chunk, so a span can never straddle a page boundary.
        self.state
            .texts()
            .into_iter()
            .map(|(number, text)| {
                Ok(Chunk {
                    location: TextLocation::rendered(
                        0..text.len(),
                        page_number(number)?,
                        [WHOLE_PAGE],
                    ),
                    data: TextData::new(text),
                    hints: Vec::new(),
                })
            })
            .collect()
    }

    fn lift(&self, chunk: &Chunk<Text>, local: TextLocation) -> Option<TextLocation> {
        // The chunk is already page-local, so the recognizer's range is the
        // page-local range; just validate it against the page's own bounds.
        let chunk_range = chunk.location.range()?;
        let local_range = local.range()?;
        if local_range.start > local_range.end || local_range.end > chunk_range.end {
            return None;
        }
        let number = chunk.location.page()?;

        // Resolve the entity's rendered rectangles from this page's glyph
        // geometry. The range is byte offsets, but glyph geometry is keyed by
        // character offset, so convert against the page text (which the chunk
        // carries) before looking the span up. A span covering only synthetic
        // gaps yields no boxes, so falls back to a whole-page anchor: the
        // entity is still located on its page.
        let page_text = chunk.data.as_str();
        let rects = self
            .state
            .geometry(number.get())
            .and_then(|geometry| {
                let char_start = page_text.get(..local_range.start)?.chars().count();
                let char_end = page_text.get(..local_range.end)?.chars().count();
                let boxes = geometry.rects_for(char_start..char_end);
                (!boxes.is_empty()).then_some(boxes)
            })
            .unwrap_or_else(|| vec![WHOLE_PAGE]);

        // PDF text has no flat source byte coordinate (glyph runs in content
        // streams), so no byte anchor is carried — only the page-local span and
        // the rendered rectangles.
        Some(TextLocation::rendered(local_range.clone(), number, rects))
    }

    /// A rendered-page mark becomes the page-local span of the glyphs it
    /// covers, keeping the reviewer's rectangles. The glyphs must form one
    /// span of the page text (see [`ContiguousSpan`]): a box over a table
    /// column covers glyphs with other text between them, and is refused
    /// rather than deleting that text too.
    fn resolve(&self, location: TextLocation) -> Result<TextLocation> {
        let TextLocation::Marked(mark) = &location else {
            return Ok(location);
        };
        let Marked::Rendered { page, rects } = mark else {
            return Err(Error::malformed(
                "a source-byte mark does not address a PDF page",
            ));
        };
        let number = page.get();
        let text = self.state.text(number)?;
        let geometry = self.state.geometry(number).ok_or_else(|| {
            Error::malformed(format!(
                "page {number} has no glyph geometry to place a mark on"
            ))
        })?;
        // Glyphs address characters; the span addresses bytes.
        let bytes: Vec<usize> = text
            .char_indices()
            .map(|(index, _)| index)
            .chain([text.len()])
            .collect();
        let pieces = geometry
            .glyphs_in(rects)
            .map(
                |chars| match (bytes.get(chars.start), bytes.get(chars.end)) {
                    (Some(&start), Some(&end)) => Ok(start..end),
                    _ => Err(Error::malformed(format!(
                        "a glyph on page {number} is outside its text"
                    ))),
                },
            )
            .collect::<Result<Vec<_>>>()?;
        let span = text.contiguous_span(pieces)?;
        Ok(TextLocation::rendered(span, *page, rects.clone()))
    }
}

#[async_trait::async_trait]
impl DataReader<Text> for PdfStream {
    async fn read_at(&self, location: &TextLocation) -> Result<TextData> {
        let (range, number) = page_span(location)?;
        self.state
            .text(number)?
            .get(range.clone())
            .map(TextData::new)
            .ok_or_else(|| {
                Error::malformed(format!(
                    "range {}..{} is outside page {number}'s text or splits a character",
                    range.start, range.end
                ))
            })
    }
}

#[async_trait::async_trait]
impl DataWriter<Text> for PdfStream {
    async fn write_at(&mut self, redactions: Redactions<Text>) -> Result<()> {
        let spans = redactions
            .into_iter()
            .map(|(location, replacement)| {
                let cover = match replacement {
                    TextReplacement::Covered { color } => Some(color),
                    _ => None,
                };
                page_span(&location).map(|(range, page)| Span {
                    page,
                    range: range.clone(),
                    cover,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.state.record(spans)
    }
}

/// The page-local span and page a location addresses: PDF text is read and
/// written by both.
///
/// # Errors
///
/// [`MalformedInput`] for a location with no span (an unresolved mark) or no
/// page.
///
/// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn page_span(location: &TextLocation) -> Result<(&Range<usize>, u32)> {
    match (location.range(), location.page()) {
        (Some(range), Some(page)) => Ok((range, page.get())),
        _ => Err(Error::malformed(
            "a PDF location needs a page-local span and its page",
        )),
    }
}

#[cfg(test)]
mod tests {
    use elide_core::primitive::Color;

    use super::*;
    use crate::content::text::Text;
    use crate::fixtures::{DocBuilder, Page, shown, type1};
    use crate::pdf::Pdf;

    /// The body stream of a one-page document showing `Jane Roe`.
    fn body() -> PdfStream {
        let mut pdf = DocBuilder::with_version("1.5");
        let font = pdf.add(type1("Helvetica"));
        pdf.page(Page::new().font("F1", font).ops(shown("Jane Roe")));
        let bytes = pdf.bytes();
        let blocks = Pdf::open(&bytes).unwrap().read(Text).unwrap();
        PdfStream {
            state: PdfState::new(blocks),
        }
    }

    fn redaction(page: u32, range: Range<usize>) -> (TextLocation, TextReplacement) {
        (
            TextLocation::rendered(range, page_number(page).unwrap(), [WHOLE_PAGE]),
            TextReplacement::replaced("[NAME]"),
        )
    }

    /// A covered span is recorded with its color, to be covered in place.
    #[tokio::test]
    async fn a_covered_span_is_recorded_as_covered() {
        let mut body = body();
        let (location, _) = redaction(1, 0..4);
        let red = Color::rgb(200, 0, 0);
        body.write_at(Redactions::from([(
            location,
            TextReplacement::covered(red),
        )]))
        .await
        .unwrap();
        assert_eq!(body.state.detections()[0].cover, Some(red));
    }

    /// A batch with one span the document doesn't have records none of it.
    #[tokio::test]
    async fn a_failed_batch_records_nothing() {
        let mut body = body();
        let batch = Redactions::from([redaction(1, 0..4), redaction(2, 0..4)]);
        assert!(body.write_at(batch).await.is_err());
        assert!(body.state.detections().is_empty());

        body.write_at(Redactions::from([redaction(1, 0..4)]))
            .await
            .unwrap();
        assert_eq!(body.state.detections().len(), 1);
    }

    /// An empty span is checked like any other before it is skipped: on a
    /// page the document doesn't have, or reversed, it fails the batch.
    #[tokio::test]
    async fn an_empty_span_is_checked_before_it_is_skipped() {
        let mut body = body();
        let missing = Redactions::from([redaction(1, 0..4), redaction(2, 0..0)]);
        assert!(body.write_at(missing).await.is_err());
        assert!(body.state.detections().is_empty());
        #[allow(clippy::reversed_empty_ranges)]
        let reversed = Redactions::from([redaction(1, 0..4), redaction(1, 4..2)]);
        assert!(body.write_at(reversed).await.is_err());
        assert!(body.state.detections().is_empty());

        body.write_at(Redactions::from([redaction(1, 2..2)]))
            .await
            .unwrap();
        assert!(body.state.detections().is_empty());
    }
}
