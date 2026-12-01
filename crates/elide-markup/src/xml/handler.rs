//! The XML [`Format`] descriptor, over the shared markup engine.

use elide_codec::{Format, FormatId};

use super::loader;

/// Stable [`FormatId`] for the XML codec.
pub const FORMAT_ID: FormatId = FormatId::new("elide.text.xml");

/// The XML [`Format`], resolved by `.xml` and the XML content types.
pub fn format() -> Format {
    Format::with_document_loader(FORMAT_ID, loader())
        .with_extensions(["xml"])
        .with_content_types(["application/xml", "text/xml"])
}
