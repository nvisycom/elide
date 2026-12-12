//! HTML codec side: the [`Format`] descriptor for HTML.
//!
//! HTML runs on the shared markup engine, the same byte-span tokenize-and-splice
//! [`ExtractStream`] /
//! [`MarkupDocument`], configured leniently
//! (see [`MarkupConfig::html`]). There is
//! no separate HTML stream or document type; this module supplies only the
//! [`Format`].
//!
//! [`ExtractStream`]: elide_codec::extract::ExtractStream
//! [`MarkupDocument`]: crate::engine::document::MarkupDocument
//! [`MarkupConfig::html`]: crate::engine::config::MarkupConfig::html

use elide_codec::{Format, FormatId};

use super::loader;

/// Stable [`FormatId`] for the HTML codec.
pub const FORMAT_ID: FormatId = FormatId::new("elide.text.html");

/// The HTML [`Format`], resolved by `.html`/`.htm` and `text/html`.
pub fn format() -> Format {
    Format::with_document_loader(FORMAT_ID, loader())
        .with_extensions(["html", "htm"])
        .with_content_types(["text/html"])
}
