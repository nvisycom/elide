//! EXIF metadata: read it, strip it, and remove or overwrite single fields.
//!
//! Each surfaced field is labelled with what it is (a location, a person, a
//! device, a time): the codec streams the fields as an image's properties, a
//! segment per field, so the label is what the whole segment is, and a
//! recognizer can also find something inside a free-text field's value.
//!
//! Backed by `exifkit`, which reads and writes EXIF in JPEG, PNG, and TIFF,
//! lists and cuts the metadata blocks outside it (XMP, IPTC, comments, text
//! chunks, appended images), and never panics on malformed input.
//!
//! The reduce/write/check engine is `Source` (in `source`); the tag sets it
//! acts on are in `tags`; the entry point is [`ImageBuffer`], which opens the
//! image once and drives these helpers with a format it already knows.
//!
//! [`ImageBuffer`]: crate::ImageBuffer

#[cfg(all(feature = "codec", feature = "_internal"))]
mod entity;
mod source;
mod tags;
mod value;

#[cfg(all(feature = "codec", feature = "_internal"))]
pub(crate) use self::entity::{groups, stream_fields};
pub(crate) use self::source::{Scrubbed, Source};
#[cfg(all(feature = "codec", feature = "_internal"))]
pub(crate) use self::tags::Field;

/// What a decode kept beside what renders the image and holds the EXIF
/// structure together, which its encoded output is checked against: nothing,
/// the surfaced fields, the thumbnail, or both.
#[cfg(all(feature = "codec", feature = "_internal"))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Keep {
    /// Every EXIF tag a surfaced field reads, in the IFD it reads it from.
    pub(crate) fields: bool,
    /// The IFD1 JPEG thumbnail with its IFD, outside a TIFF.
    pub(crate) thumbnail: bool,
}

/// EXIF test fixtures for this crate's unit tests.
#[cfg(all(test, any(feature = "jpeg", all(feature = "png", feature = "tiff"))))]
pub(crate) mod testing {
    #[cfg(feature = "jpeg")]
    use std::io::Cursor;

    #[cfg(feature = "jpeg")]
    use exifkit::ExifWriter;
    use exifkit::value::Rational;
    use exifkit::{Exif, tag};

    /// Set a GPS latitude of 51° 0' 0".
    pub(crate) fn set_gps(exif: &mut Exif) {
        let degrees = [
            Rational::new(51, 1),
            Rational::new(0, 1),
            Rational::new(0, 1),
        ];
        exif.set(tag::GPS_LATITUDE, degrees).expect("set gps");
    }

    /// A 2x2 JPEG with no EXIF.
    #[cfg(feature = "jpeg")]
    pub(crate) fn bare_jpeg() -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = image::RgbImage::from_pixel(2, 2, image::Rgb([200, 30, 30]));
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
            .expect("encode jpeg");
        bytes
    }

    /// A 2x2 JPEG carrying the EXIF `build` makes.
    #[cfg(feature = "jpeg")]
    pub(crate) fn jpeg_with(build: impl FnOnce(&mut Exif)) -> Vec<u8> {
        let mut exif = Exif::new();
        build(&mut exif);
        ExifWriter::new()
            .write(&exif, &bare_jpeg())
            .expect("write exif")
    }

    /// `jpeg` with `junk`, bytes no tag references, grown into its EXIF
    /// segment.
    #[cfg(feature = "jpeg")]
    pub(crate) fn with_unreferenced(jpeg: &[u8], junk: &[u8]) -> Vec<u8> {
        let start = jpeg.windows(6).position(|w| w == b"Exif\0\0").unwrap() - 4;
        let length = usize::from(u16::from_be_bytes([jpeg[start + 2], jpeg[start + 3]]));
        let mut bytes = jpeg[..start + 2].to_vec();
        bytes.extend_from_slice(&u16::try_from(length + junk.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(&jpeg[start + 4..start + 2 + length]);
        bytes.extend_from_slice(junk);
        bytes.extend_from_slice(&jpeg[start + 2 + length..]);
        bytes
    }

    /// Whether `needle` occurs in `haystack`.
    #[cfg(feature = "jpeg")]
    pub(crate) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }
}
