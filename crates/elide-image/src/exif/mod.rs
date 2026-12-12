//! EXIF metadata: read it, strip it, and remove or overwrite single fields.
//!
//! Each surfaced field is labelled with what it is (a location, a person, a
//! device, a time), and the orchestrator turns the label into an
//! `Entity<Metadata>`; a recognizer can also find something inside a free-text
//! field's value.
//!
//! Backed by `exifkit`, which reads and writes EXIF in JPEG, PNG, and TIFF,
//! lists and cuts the metadata blocks outside it (XMP, IPTC, comments, text
//! chunks, appended images), and never panics on malformed input.
//!
//! The read/strip/edit/transfer engine is `Source` (in `source`); the tag sets
//! it acts on are in `tags`; the entry point is [`ImageBuffer`], which opens
//! the image once and drives these helpers with a format it already knows.
//!
//! [`ImageBuffer`]: crate::ImageBuffer

mod entity;
mod source;
mod tags;
mod value;

pub(crate) use self::source::{Scrubbed, Source};

/// EXIF test fixtures for this crate's unit tests.
#[cfg(all(test, feature = "jpeg"))]
pub(crate) mod testing {
    use std::io::Cursor;

    use exifkit::{Exif, ExifWriter};

    /// A 2x2 JPEG with no EXIF.
    pub(crate) fn bare_jpeg() -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = image::RgbImage::from_pixel(2, 2, image::Rgb([200, 30, 30]));
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
            .expect("encode jpeg");
        bytes
    }

    /// A 2x2 JPEG carrying the EXIF `build` makes.
    pub(crate) fn jpeg_with(build: impl FnOnce(&mut Exif)) -> Vec<u8> {
        let mut exif = Exif::new();
        build(&mut exif);
        ExifWriter::new()
            .write(&exif, &bare_jpeg())
            .expect("write exif")
    }

    /// Whether `needle` occurs in `haystack`.
    pub(crate) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }
}
