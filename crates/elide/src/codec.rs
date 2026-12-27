//! Codec: decode documents into modality payloads, then re-encode them.
//!
//! Format handlers (text, JSON, HTML, images, audio, …) sit behind a
//! [`FormatRegistry`]: each turns raw bytes into something recognizers and
//! operators can address, then folds the redactions back into the original
//! container. The codec *contracts* come from [`elide_codec`]; the
//! [`FormatRegistry`] that assembles the handlers comes from [`elide_format`].
//!
//! Every decode takes a [`HiddenContentPolicy`]: what to do with each kind of
//! hidden content (document properties, comments and revisions, previews,
//! scripts, external references). Each format resolves it against the kinds
//! it can surface: a kind it strips is gone before detection runs, a kind it
//! keeps is surfaced to detection and redacted, and anything it cannot keep is
//! stripped and reported as such. Every document embedded in the decoded one is
//! handled under the same policy, and every encode checks the output carries
//! nothing it stripped.
//!
//! [`FormatRegistry`]: elide_format::FormatRegistry
//! [`HiddenContentPolicy`]: crate::content::HiddenContentPolicy

// The codec contract: the document/stream types and the loader/native-document
// traits a format implements, plus the `ContentData` its `decode`/`encode`
// signatures speak in. The registry that assembles the formats comes from the
// assembly crate. The crate's internal helpers
// (`string`, `extract`) and test doubles (`mocks`) are deliberately not
// re-exported here.
#[doc(inline)]
pub use elide_codec::content::{Charset, CharsetSource, ContentData};
#[doc(inline)]
pub use elide_codec::{
    Blob, Decoded, Document, DocumentLoader, Encode, Format, FormatId, LeafDocument, Loader,
    LocalId, Native, Stream, StreamMut, Stripped, StrippedContent, TypedStream,
};
#[doc(inline)]
pub use elide_format::FormatRegistry;

/// PDF codec: the format constructors and the raster settings they take.
///
/// [`pdf_format`] and [`pdf_format_with`] build the format, configured with a
/// [`RasterMode`] and a [`Dpi`].
///
/// Pass a constructor to [`FormatRegistry::with_replaced_format`] to swap the
/// registered handler for a specific format (e.g. the raster path).
///
/// [`pdf_format`]: elide_pdf::codec::pdf_format
/// [`pdf_format_with`]: elide_pdf::codec::pdf_format_with
/// [`RasterMode`]: elide_pdf::primitive::RasterMode
/// [`Dpi`]: elide_pdf::primitive::Dpi
/// [`FormatRegistry::with_replaced_format`]: elide_format::FormatRegistry::with_replaced_format
#[cfg(feature = "codec-pdf")]
#[cfg_attr(docsrs, doc(cfg(feature = "codec-pdf")))]
pub mod pdf {
    #[doc(inline)]
    pub use elide_pdf::codec::pdf_format;
    #[cfg(feature = "codec-pdf-render")]
    #[doc(inline)]
    pub use elide_pdf::codec::pdf_format_with;
    #[doc(inline)]
    pub use elide_pdf::primitive::{Dpi, RasterMode};
}

/// Raster-image codec: the PNG, JPEG, and TIFF format constructors.
///
/// Pass a constructor to [`FormatRegistry::with_replaced_format`] to swap the
/// registered handler for a specific format.
///
/// [`FormatRegistry::with_replaced_format`]: elide_format::FormatRegistry::with_replaced_format
#[cfg(any(feature = "codec-png", feature = "codec-jpeg", feature = "codec-tiff"))]
#[cfg_attr(
    docsrs,
    doc(cfg(any(feature = "codec-png", feature = "codec-jpeg", feature = "codec-tiff")))
)]
pub mod image {
    #[cfg(feature = "codec-jpeg")]
    #[doc(inline)]
    pub use elide_image::codec::jpeg_format;
    #[cfg(feature = "codec-png")]
    #[doc(inline)]
    pub use elide_image::codec::png_format;
    #[cfg(feature = "codec-tiff")]
    #[doc(inline)]
    pub use elide_image::codec::tiff_format;
}

/// Plain-text codec constructors: the TXT, JSON, and CSV formats.
///
/// The `*_format` constructors build the plain-text formats, and
/// [`csv_format_with`] builds one for a custom CSV dialect.
///
/// Pass a constructor to [`FormatRegistry::with_replaced_format`] to swap the
/// registered handler for a specific format.
///
/// [`csv_format_with`]: elide_plain::csv_format_with
/// [`FormatRegistry::with_replaced_format`]: elide_format::FormatRegistry::with_replaced_format
#[cfg(any(feature = "codec-txt", feature = "codec-json", feature = "codec-csv"))]
#[cfg_attr(
    docsrs,
    doc(cfg(any(feature = "codec-txt", feature = "codec-json", feature = "codec-csv")))
)]
pub mod plain {
    #[cfg(feature = "codec-json")]
    #[doc(inline)]
    pub use elide_plain::json_format;
    #[cfg(feature = "codec-txt")]
    #[doc(inline)]
    pub use elide_plain::txt_format;
    #[cfg(feature = "codec-csv")]
    #[doc(inline)]
    pub use elide_plain::{csv_format, csv_format_with};
}

/// Markup codec: the `*_format` constructors for the HTML and XML handlers.
///
/// Pass a constructor to [`FormatRegistry::with_replaced_format`] to swap the
/// registered handler for a specific format.
///
/// [`FormatRegistry::with_replaced_format`]: elide_format::FormatRegistry::with_replaced_format
#[cfg(any(feature = "codec-html", feature = "codec-xml"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "codec-html", feature = "codec-xml"))))]
pub mod markup {
    #[cfg(feature = "codec-html")]
    #[doc(inline)]
    pub use elide_markup::html_format;
    #[cfg(feature = "codec-xml")]
    #[doc(inline)]
    pub use elide_markup::xml_format;
}

/// Email codec: the EML and mbox format constructors.
///
/// A message's bodies and attachments are documents of their own, read by
/// the other formats the registry holds: register the HTML and text formats
/// with these to redact message bodies.
#[cfg(feature = "codec-eml")]
#[cfg_attr(docsrs, doc(cfg(feature = "codec-eml")))]
pub mod mail {
    #[doc(inline)]
    pub use elide_mail::eml_format;
    #[cfg(feature = "codec-mbox")]
    #[doc(inline)]
    pub use elide_mail::mbox_format;
}

/// Office-document codec: the DOCX, PPTX, and XLSX format constructors.
///
/// The `*_format` constructors build the OOXML containers; none takes
/// configuration.
///
/// Pass a constructor to [`FormatRegistry::with_replaced_format`] to swap the
/// registered handler for a specific format.
///
/// [`FormatRegistry::with_replaced_format`]: elide_format::FormatRegistry::with_replaced_format
#[cfg(any(feature = "codec-docx", feature = "codec-pptx", feature = "codec-xlsx"))]
#[cfg_attr(
    docsrs,
    doc(cfg(any(feature = "codec-docx", feature = "codec-pptx", feature = "codec-xlsx")))
)]
pub mod office {
    #[cfg(feature = "codec-docx")]
    #[doc(inline)]
    pub use elide_office::codec::docx_format;
    #[cfg(feature = "codec-pptx")]
    #[doc(inline)]
    pub use elide_office::codec::pptx_format;
    #[cfg(feature = "codec-xlsx")]
    #[doc(inline)]
    pub use elide_office::codec::xlsx_format;
}
