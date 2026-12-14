//! XLSX codec: a workbook as a document whose body is a stream of cells.
//!
//! Beside the [`Stream<Tabular>`] of cells, the [`Document`] has a text stream
//! over its content outside them (comments, drawings, charts, external
//! hyperlink targets), a [`Blob`] per embedding, and a properties stream per
//! document-property part.
//!
//! A cell holds text, so a `TabularReplacement`'s cell treatment applies
//! through the shared text-redaction helper. Only the *location* is tabular: a
//! `(sheet, row, column)` address with an optional intra-cell byte range. The
//! [`XlsxDocument`] re-packs the workbook byte-faithfully, de-sharing any
//! shared-string cell that a redaction changed so other cells keep the pooled
//! value, and splicing the redacted text and folding the redacted
//! embedding/property parts in alongside.
//!
//! [`Document`]: elide_codec::Document
//! [`Stream<Tabular>`]: elide_codec::Stream
//! [`Blob`]: elide_codec::Blob
//! [`XlsxDocument`]: document::XlsxDocument

mod document;
mod loader;
mod state;
mod stream;

use elide_codec::{Format, FormatId};
use elide_core::content::ContentClass;

use self::loader::XlsxDocumentLoader;
use super::{CodecIdentity, format_of};

/// The XLSX codec's identity: SpreadsheetML workbooks.
#[derive(Debug)]
pub(super) struct XlsxCodec;

impl CodecIdentity for XlsxCodec {
    const CONTENT_TYPE: &'static str =
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
    const EXTENSION: &'static str = "xlsx";
    const FORMAT_ID: FormatId = FormatId::new("elide.tabular.xlsx");
    const SURFACES: &'static [ContentClass] = &[
        ContentClass::Properties,
        ContentClass::Comment,
        ContentClass::AltText,
    ];
}

/// The non-cell text stream's document-local id (not a zip entry), beside the
/// cell body stream's shared [`BODY_STREAM_ID`].
///
/// [`BODY_STREAM_ID`]: crate::codec::ooxml::BODY_STREAM_ID
const TEXT_STREAM_ID: &str = "text";

/// The XLSX [`Format`]: Excel workbooks, resolved by `.xlsx`.
pub fn format() -> Format {
    format_of::<XlsxCodec>(XlsxDocumentLoader)
}
