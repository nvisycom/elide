//! Codec adapters for Office documents: the DOCX, PPTX, and XLSX formats.
//!
//! `docx` and `pptx` are thin `OoxmlCodec` seams — a marker plus a `format()` —
//! over the shared element-text `ooxml` adapter; `xlsx` is its own codec
//! (shared-string cells are not the element-text path). Each names its identity
//! through `CodecIdentity` and builds its [`Format`] through `format_of`. The
//! `docProps/*` document-property parts every OOXML container surfaces as its
//! properties are handled once in `ooxml::props`.

mod docx;
pub(crate) mod ooxml;
mod pptx;
mod xlsx;

use elide_codec::{DocumentLoader, Format, FormatId, LocalId};
use elide_core::content::ContentClass;

pub use self::docx::format as docx_format;
pub use self::pptx::format as pptx_format;
pub use self::xlsx::format as xlsx_format;
use crate::opc::PartPath;

/// An Office codec's identity: the stable [`FormatId`] it registers under, and
/// the file extension and MIME type it resolves by. The extension doubles as
/// the short lowercase name of the format in its error messages (`docx`).
pub(crate) trait CodecIdentity {
    /// The stable codec [`FormatId`].
    const FORMAT_ID: FormatId;

    /// The file extension the format resolves by, without the dot.
    const EXTENSION: &'static str;

    /// The MIME type the format resolves by.
    const CONTENT_TYPE: &'static str;

    /// The classes of content the format surfaces beside its body: every class
    /// its decode keeps when the policy does.
    const SURFACES: &'static [ContentClass];
}

/// The [`Format`] of codec `C`: `loader`, resolved by `C`'s extension and MIME
/// type, surfacing `C`'s classes.
pub(crate) fn format_of<C: CodecIdentity>(loader: impl DocumentLoader) -> Format {
    Format::with_document_loader(C::FORMAT_ID, loader)
        .with_extensions([C::EXTENSION])
        .with_content_types([C::CONTENT_TYPE])
        .with_surfaces(C::SURFACES.iter().copied())
}

/// The package part a document-local id names: a property part or an embedding
/// is identified by its zip entry path.
pub(crate) fn part_path(id: &LocalId) -> PartPath {
    PartPath::from(id.as_str())
}

/// The document-local id of the package part at `path`: its zip entry path.
pub(crate) fn local_id(path: &PartPath) -> LocalId {
    LocalId::new(path.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::docx::WordFormat;
    use crate::opc::sanitize::{Sanitizer, kept_classes};
    use crate::opc::xml::attributes::ALT_TEXT;
    use crate::pptx::SlideFormat;
    use crate::xlsx::SheetFormat;

    /// The classes a format's tables imply it surfaces: what its text
    /// attributes and the alternative text hold, and what its sanitizing
    /// removes only unless kept.
    fn implied(format: &dyn Sanitizer) -> HashSet<ContentClass> {
        let attributes = format.text_attributes().iter().chain(ALT_TEXT);
        let held = attributes.filter_map(|attribute| attribute.holds?.class());
        held.chain(kept_classes(format)).collect()
    }

    #[test]
    fn each_codec_surfaces_what_its_tables_imply() {
        let surfaces = |classes: &[ContentClass]| classes.iter().copied().collect::<HashSet<_>>();
        assert_eq!(surfaces(docx::DocxCodec::SURFACES), implied(&WordFormat));
        assert_eq!(surfaces(pptx::PptxCodec::SURFACES), implied(&SlideFormat));
        assert_eq!(surfaces(xlsx::XlsxCodec::SURFACES), implied(&SheetFormat));
    }
}
