//! The XML [`Format`] descriptor, over the shared markup engine.

use elide_codec::{Format, FormatId};

use super::loader;

/// Stable [`FormatId`] for the XML codec.
pub const FORMAT_ID: FormatId = FormatId::new("elide.text.xml");

/// The XML [`Format`], resolved by `.xml` and the XML content types.
///
/// Beside its body, it surfaces comments, when kept, as segments of the body.
pub fn format() -> Format {
    let loader = loader();
    let surfaces = loader.config.surfaces();
    Format::with_document_loader(FORMAT_ID, loader)
        .with_extensions(["xml"])
        .with_content_types(["application/xml", "text/xml"])
        .with_surfaces(surfaces.iter().copied())
}
