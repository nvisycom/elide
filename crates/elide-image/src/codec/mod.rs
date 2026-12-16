//! Codec adapters for images: the PNG, JPEG, and TIFF formats.
//!
//! Each raster format decodes into a [`Document`]: the pixel [`Stream`] (the
//! decoded image, redacted in place and re-encoded), and, as the resolved
//! hidden-content policy keeps them, the `#exif` stream (the image's
//! properties: a text segment per surfaced EXIF field) and the `#thumbnail`
//! stream (the EXIF thumbnail's pixels). The native document encodes the
//! pixels once, with the redacted fields and thumbnail written into their
//! metadata. The three formats differ only in their id, lookup keys, and the
//! kinds they surface (the `impl_image_handler!` macro); the shared
//! decode-redact-recompose body is `ImageDocumentLoader`, split across
//! `image_loader` (decode into parts), `image_stream` (a pixel part),
//! `properties` (the properties part), and `image_document` (encoding the
//! image).
//!
//! [`Document`]: elide_codec::Document
//! [`Stream`]: elide_codec::Stream

#[cfg(feature = "_internal")]
mod macros;

#[cfg(feature = "_internal")]
mod image_document;
#[cfg(feature = "_internal")]
mod image_loader;
#[cfg(feature = "_internal")]
mod image_stream;
#[cfg(feature = "jpeg")]
mod jpeg_handler;
#[cfg(feature = "png")]
mod png_handler;
#[cfg(feature = "_internal")]
mod properties;
#[cfg(feature = "tiff")]
mod tiff_handler;

/// The `#exif` part id: the image's properties, a text segment per surfaced
/// EXIF field.
#[cfg(feature = "_internal")]
const EXIF_PART_ID: &str = "#exif";

/// The pixel body part id: the decoded (redacted) image.
#[cfg(feature = "_internal")]
const PIXEL_PART_ID: &str = "pixels";

/// The `#thumbnail` part id: the EXIF thumbnail's pixels.
#[cfg(feature = "_internal")]
const THUMBNAIL_PART_ID: &str = "#thumbnail";

/// The JPEG format's id, which names the JPEG format and every `#thumbnail`
/// stream, an EXIF thumbnail being a JPEG whatever its host's format.
#[cfg(feature = "_internal")]
const JPEG_FORMAT_ID: &str = "elide.image.jpeg";

#[cfg(feature = "jpeg")]
pub use self::jpeg_handler::format as jpeg_format;
#[cfg(feature = "png")]
pub use self::png_handler::format as png_format;
#[cfg(feature = "tiff")]
pub use self::tiff_handler::format as tiff_format;

#[cfg(all(test, feature = "png", not(feature = "jpeg")))]
mod tests {
    use elide_core::content::ContentKind;

    /// Without the JPEG decoder an EXIF thumbnail never opens, so a PNG does
    /// not declare it.
    #[test]
    fn without_the_jpeg_decoder_no_thumbnail_is_surfaced() {
        assert_eq!(
            super::png_format().surfaces(),
            [ContentKind::Body, ContentKind::Properties]
        );
    }
}
