//! EML: one email message. Its header fields a reader shows are a text stream;
//! its bodies and attachments are blobs, each redacted by its own format.

mod document;
mod headers;

use elide_codec::{Format, FormatId};
use elide_core::content::ContentKind;

use self::document::EmlLoader;

/// Stable [`FormatId`] for the EML codec.
pub const FORMAT_ID: FormatId = FormatId::new("elide.mail.eml");

/// The EML [`Format`], resolved by `.eml`, `message/rfc822`, and its UTF-8
/// form `message/global`.
pub fn format() -> Format {
    Format::with_document_loader(FORMAT_ID, EmlLoader)
        .with_surfaces([ContentKind::Transport, ContentKind::Properties])
        .with_extensions(["eml"])
        .with_content_types(["message/rfc822", "message/global"])
}
