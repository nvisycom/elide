//! The codec adapter for PDF: the format, decoded for redaction.
//!
//! A decoded document surfaces:
//!
//! - the page text, as the body `Stream<Text>` (`PdfStream`, part `body`);
//! - the outline titles, as a `Stream<Text>` of class `navigation` (part
//!   `outline`), one segment per item named by its place in the tree
//!   (`Outline/2/1`): navigation is visible content, so the format keeps it
//!   under every policy;
//! - when the policy keeps them, the document properties, as a `Stream<Text>`
//!   of class `properties` (part `properties`), one segment per `/Info` entry,
//!   XMP value, or `/Lang` that is no language tag, named by its key
//!   (`Info/Author`, `xmp:dc:creator[1]`, `Lang`);
//! - (with the `render` feature) a `Stream<Image>` per page redacted from its
//!   render (`PageStream`);
//! - a [`Blob`] per embedded image and attachment.
//!
//! A segment redacted to nothing removes the entry, value, or outline item it
//! stands for. A page is redacted one of two ways:
//!
//! - **Glyph deletion** (the default): the text detected on the page's text
//!   layer is deleted from the content streams, keeping a selectable text layer
//!   with the detected spans gone. A removed span's text closes up; a covered
//!   one keeps its place under a black box. A redaction on the body stream is
//!   recorded on its `PdfState` and applied on encode.
//! - **From its render** (feature `render`): the page is rendered, the image
//!   pipeline detects on what it shows (OCR) and redacts the render, and encode
//!   replaces the page by it. This is every page under [`RasterMode::Always`],
//!   and under the default mode a scanned page, or one that draws text whose
//!   glyphs can't be placed (in a font whose widths can't be known, or written
//!   vertically). Its text layer is never read.
//!
//! [`pdf_format`] decodes for glyph deletion; with the `render` feature
//! [`pdf_format_with`] takes an explicit [`RasterMode`].
//!
//! [`RasterMode`]: crate::primitive::RasterMode
//! [`RasterMode::Always`]: crate::primitive::RasterMode::Always
//! [`Blob`]: elide_codec::Blob

mod blob_id;
mod document;
#[cfg(test)]
mod field_streams;
mod loader;
#[cfg(feature = "render")]
mod page;
mod plan;
mod state;
mod stream;

use std::num::NonZeroU32;

use elide_codec::{Format, FormatId};
use elide_core::content::ContentClass;
use elide_core::{Error, Result};

use self::loader::PdfDocumentLoader;
#[cfg(feature = "render")]
use crate::primitive::{Dpi, RasterMode};

/// The stable [`FormatId`] of the PDF format, `elide.document.pdf`.
pub const FORMAT_ID: FormatId = FormatId::new("elide.document.pdf");

/// The 1-based page `number` as a location names it.
///
/// # Errors
///
/// [`MalformedInput`] for page 0: the document's pages are numbered from 1, so
/// it names none of them.
///
/// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn page_number(number: u32) -> Result<NonZeroU32> {
    NonZeroU32::new(number).ok_or_else(|| Error::malformed("pages are numbered from 1, not 0"))
}

/// The body stream's part id; excluded from the blob-part fold on assemble.
const BODY_PART_ID: &str = "body";

/// The properties stream's part id.
const PROPERTIES_PART_ID: &str = "properties";

/// The outline stream's part id.
const OUTLINE_PART_ID: &str = "outline";

/// The resolution a scanned page is rendered at for OCR, outside
/// [`RasterMode::Always`].
#[cfg(feature = "render")]
const SCAN_DPI: Dpi = Dpi::OCR;

/// The PDF [`Format`], decoding pages for glyph deletion.
///
/// It surfaces the streams the [module](crate::codec) lists; every other kind
/// of hidden content, annotations and comments among them, is stripped and
/// recorded. A form field is flattened into the page it shows on, its
/// interactive field stripped; alternate text is stripped and recorded.
///
/// With the `render` feature, scanned pages are also rendered for OCR, the
/// raster mode [`Auto`]; build the format with `pdf_format_with` for another
/// mode.
///
/// [`Auto`]: crate::primitive::RasterMode::Auto
pub fn pdf_format() -> Format {
    format(PdfDocumentLoader::default())
}

/// The PDF [`Format`] under an explicit [`RasterMode`].
///
/// [`Always`] replaces every page by a redacted image of it; [`Auto`] deletes
/// glyphs and renders only scanned pages; [`Never`] deletes glyphs and renders
/// nothing.
///
/// [`Always`]: RasterMode::Always
/// [`Auto`]: RasterMode::Auto
/// [`Never`]: RasterMode::Never
#[cfg(feature = "render")]
#[cfg_attr(docsrs, doc(cfg(feature = "render")))]
pub fn pdf_format_with(raster: RasterMode) -> Format {
    format(PdfDocumentLoader::new(raster))
}

/// The PDF [`Format`] decoding through `loader`.
fn format(loader: PdfDocumentLoader) -> Format {
    Format::with_document_loader(FORMAT_ID, loader)
        .with_extensions(["pdf"])
        .with_content_types(["application/pdf"])
        .with_surfaces([ContentClass::Properties, ContentClass::Navigation])
}
