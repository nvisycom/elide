//! `impl_image_handler!`: generate a per-format image `format()` constructor.

/// Stamp out the `format()` constructor for one image format.
macro_rules! impl_image_handler {
    (
        format_id = $format_id:expr,
        image_format = $image_format:expr,
        extensions = [$($ext:literal),* $(,)?],
        content_types = [$($mime:literal),* $(,)?],
        surfaces = [$($class:ident),* $(,)?] $(,)?
    ) => {
        /// Stable [`FormatId`] for this image codec.
        ///
        /// [`FormatId`]: elide_codec::FormatId
        pub const FORMAT_ID: ::elide_codec::FormatId = ::elide_codec::FormatId::new($format_id);

        /// This container's [`Format`], decoding an image's pixels and
        /// metadata.
        ///
        /// Decodes into a [`Document`] of the pixel stream, plus a stream of
        /// each hidden class it surfaces that the resolved hidden-content
        /// policy keeps.
        ///
        /// [`Format`]: elide_codec::Format
        /// [`Document`]: elide_codec::Document
        pub fn format() -> ::elide_codec::Format {
            ::elide_codec::Format::with_document_loader(
                FORMAT_ID.clone(),
                super::image_loader::ImageDocumentLoader::new(FORMAT_ID.clone(), $image_format),
            )
            .with_extensions([$($ext),*])
            .with_content_types([$($mime),*])
            // An EXIF thumbnail is a JPEG: without the JPEG decoder it never
            // opens, so no format surfaces it.
            .with_surfaces(
                [$(::elide_core::content::ContentClass::$class),*]
                    .into_iter()
                    .filter(|&class| {
                        cfg!(feature = "jpeg") || class != ::elide_core::content::ContentClass::Thumbnail
                    }),
            )
        }
    };
}

pub(crate) use impl_image_handler;
