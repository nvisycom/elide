//! The HTML [`Format`] descriptor, over the shared markup engine.
//!
//! HTML has no stream or document type of its own: the markup engine reads it
//! leniently, in the [`HtmlVocabulary`].
//!
//! [`HtmlVocabulary`]: crate::engine::vocabulary::HtmlVocabulary

use elide_codec::{Format, FormatId};

use super::loader;

/// Stable [`FormatId`] for the HTML codec.
pub const FORMAT_ID: FormatId = FormatId::new("elide.text.html");

/// The HTML [`Format`], resolved by `.html`/`.htm` and `text/html`.
///
/// Beside its body, it surfaces form fields' values and alternative text as
/// segments of the body, as it does comments and content never displayed when
/// kept, and its `<meta>` fields as a stream of its properties, a segment per
/// field.
pub fn format() -> Format {
    let loader = loader();
    let surfaces = loader.config.surfaces();
    Format::with_document_loader(FORMAT_ID, loader)
        .with_extensions(["html", "htm"])
        .with_content_types(["text/html"])
        .with_surfaces(surfaces.iter().copied())
}
