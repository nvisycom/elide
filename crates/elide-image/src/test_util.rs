//! Small in-memory image fixtures, behind the `test-util` feature.
//!
//! A downstream crate testing metadata redaction needs a real image carrying
//! real EXIF, and a way to check whether a tag survived a round-trip, without
//! taking a direct dependency on `image` or `exifkit`. These helpers build and
//! inspect such fixtures so the test stays in this crate's vocabulary.
//!
//! Each fixture is present when the features it needs are: an image of a
//! format with that format's feature, its EXIF with `exif`.

#[cfg(any(
    feature = "png",
    all(feature = "exif", any(feature = "jpeg", feature = "tiff"))
))]
use std::io::Cursor;

use bytes::Bytes;
#[cfg(feature = "exif")]
use exifkit::ExifReader;
#[cfg(all(
    feature = "exif",
    any(feature = "jpeg", feature = "png", feature = "tiff")
))]
use exifkit::tag;
#[cfg(feature = "exif")]
use exifkit::tag::{Tag, TagOf};
#[cfg(all(
    feature = "exif",
    any(feature = "jpeg", feature = "png", feature = "tiff")
))]
use exifkit::value::Rational;
#[cfg(all(
    feature = "exif",
    any(feature = "jpeg", feature = "png", feature = "tiff")
))]
use exifkit::{Exif, ExifWriter};
use image::GenericImageView;

use crate::ImageBuffer;
use crate::modality::{ImageData, ImageFormat};

/// Decode fixture `bytes` of a known `format` into an [`ImageData`] payload.
///
/// The way ingestion does, for a test that needs the image modality's payload
/// from raw container bytes.
///
/// # Panics
///
/// Panics if `bytes` is not a decodable image of `format`; a test wanting a
/// placeholder payload should pass a real fixture (e.g. [`png`]).
#[must_use]
pub fn image_data(bytes: impl Into<Bytes>, format: ImageFormat) -> ImageData {
    let bytes = bytes.into();
    let buffer = ImageBuffer::open(&bytes, format).expect("decodable image fixture");
    ImageData::new(buffer.raster().clone(), bytes)
}

/// A tiny (1x1) decoded [`ImageData`], for a test that needs an image.
///
/// For a test that needs *some* valid image payload but does not care about its
/// pixels (it exercises the OCR artifact or an empty-recognition path, not the
/// image itself).
#[cfg(feature = "png")]
#[must_use]
pub fn blank_image_data() -> ImageData {
    image_data(png(1, 1), ImageFormat::Png)
}

/// A plain solid-colour PNG of `width`x`height` pixels, no metadata.
///
/// For a downstream test that needs a real, decodable image of a *known size*
/// (e.g. to check a normalized box scales to the right pixels) without taking a
/// direct dependency on the `image` crate.
#[cfg(feature = "png")]
#[must_use]
pub fn png(width: u32, height: u32) -> Bytes {
    Bytes::from(solid(width, height, image::ImageFormat::Png))
}

/// A tiny solid-colour JPEG carrying a GPS latitude EXIF tag.
///
/// The smallest fixture that exercises the full metadata path: a real JPEG a
/// codec decodes, with one privacy-relevant tag a recognizer surfaces and a
/// strip removes.
#[cfg(all(feature = "jpeg", feature = "exif"))]
#[must_use]
pub fn jpeg_with_gps() -> Bytes {
    jpeg_with_tags(true, &[])
}

/// A tiny solid-colour JPEG whose EXIF `ImageDescription` is `description`.
#[cfg(all(feature = "jpeg", feature = "exif"))]
#[must_use]
pub fn jpeg_with_description(description: &str) -> Bytes {
    jpeg_with_tags(false, &[("ImageDescription", description)])
}

/// A tiny solid-colour JPEG carrying the EXIF text `tags`, and GPS when `gps`.
///
/// Each tag is a tag name (`Artist`, `Make`, `Model`, `ImageDescription`, or
/// `DateTimeOriginal`) and its value; `gps` adds a GPS latitude.
///
/// # Panics
///
/// Panics on a tag name other than those five.
#[cfg(all(feature = "jpeg", feature = "exif"))]
#[must_use]
pub fn jpeg_with_tags(gps: bool, tags: &[(&str, &str)]) -> Bytes {
    let bytes = solid(4, 4, image::ImageFormat::Jpeg);
    let mut exif = Exif::new();
    if gps {
        set_gps_latitude(&mut exif);
    }
    for &(name, value) in tags {
        exif.set(TagOf::<String>::new(text_tag_named(name)), value)
            .expect("set exif fixture tag");
    }
    Bytes::from(write(&exif, &bytes))
}

/// A small JPEG whose EXIF carries an artist and a JPEG thumbnail.
#[cfg(all(feature = "jpeg", feature = "exif"))]
#[must_use]
pub fn jpeg_with_thumbnail() -> Bytes {
    let bytes = solid(4, 4, image::ImageFormat::Jpeg);
    let mut exif = Exif::new();
    exif.set(tag::ARTIST, "Jane Roe")
        .expect("set exif fixture tag");
    exif.set_thumbnail(Some(solid(2, 2, image::ImageFormat::Jpeg)));
    Bytes::from(write(&exif, &bytes))
}

/// The EXIF `ImageDescription` that `jpeg` carries, if any, for assertions.
#[cfg(feature = "exif")]
#[must_use]
pub fn description(jpeg: &[u8]) -> Option<String> {
    text_tag(jpeg, "ImageDescription")
}

/// The EXIF text tag `name` that `jpeg` carries, if any, for assertions.
///
/// The names are those [`jpeg_with_tags`] takes.
///
/// # Panics
///
/// Panics on a tag name [`jpeg_with_tags`] does not take.
#[cfg(feature = "exif")]
#[must_use]
pub fn text_tag(jpeg: &[u8], name: &str) -> Option<String> {
    let tag = text_tag_named(name);
    let (exif, _) = ExifReader::new().read(jpeg).ok()?;
    exif.get(TagOf::<String>::new(tag)).ok().flatten()
}

/// The RGBA pixel at (`x`, `y`) of the image `bytes` decode to, if any.
///
/// For asserting pixels were redacted: `None` when `bytes` do not decode or the
/// point lies outside the image.
#[must_use]
pub fn pixel(bytes: &[u8], x: u32, y: u32) -> Option<[u8; 4]> {
    let image = image::load_from_memory(bytes).ok()?;
    image.in_bounds(x, y).then(|| image.get_pixel(x, y).0)
}

/// A `width`x`height` solid-colour image encoded as `format`, no metadata.
#[cfg(any(
    feature = "png",
    all(feature = "exif", any(feature = "jpeg", feature = "tiff"))
))]
fn solid(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    let image = image::RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]));
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut Cursor::new(&mut bytes), format)
        .expect("encode image fixture");
    bytes
}

/// Set the GPS latitude the GPS fixtures carry: 51° 0' 0".
#[cfg(all(
    feature = "exif",
    any(feature = "jpeg", feature = "png", feature = "tiff")
))]
fn set_gps_latitude(exif: &mut Exif) {
    let degrees = [
        Rational::new(51, 1),
        Rational::new(0, 1),
        Rational::new(0, 1),
    ];
    exif.set(tag::GPS_LATITUDE, degrees)
        .expect("set gps fixture tag");
}

/// The EXIF text tag named `name`.
#[cfg(feature = "exif")]
fn text_tag_named(name: &str) -> Tag {
    match name {
        "Artist" => Tag::ARTIST,
        "Make" => Tag::MAKE,
        "Model" => Tag::MODEL,
        "ImageDescription" => Tag::IMAGE_DESCRIPTION,
        "DateTimeOriginal" => Tag::DATE_TIME_ORIGINAL,
        other => panic!("no text EXIF tag fixture named `{other}`"),
    }
}

/// `container` with `exif` written into it.
#[cfg(all(
    feature = "exif",
    any(feature = "jpeg", feature = "png", feature = "tiff")
))]
fn write(exif: &Exif, container: &[u8]) -> Vec<u8> {
    ExifWriter::new()
        .write(exif, container)
        .expect("write exif fixture")
}

/// A tiny solid-colour TIFF carrying a GPS latitude EXIF tag.
///
/// The TIFF counterpart of [`jpeg_with_gps`]: TIFF is EXIF's native container
/// (the metadata is the file's own IFD structure), so this exercises the
/// EXIF-as-IFD path rather than JPEG's embedded APP1 segment.
#[cfg(all(feature = "tiff", feature = "exif"))]
#[must_use]
pub fn tiff_with_gps() -> Bytes {
    let bytes = solid(4, 4, image::ImageFormat::Tiff);
    // TIFF's EXIF *is* the file's IFD: read the encoded TIFF's own IFD, add
    // GPS, and write it back.
    let (mut exif, _) = ExifReader::new()
        .read(&bytes)
        .expect("parse tiff fixture ifd");
    set_gps_latitude(&mut exif);
    Bytes::from(write(&exif, &bytes))
}

/// A tiny solid-colour PNG carrying a GPS latitude EXIF tag.
///
/// The PNG counterpart of [`jpeg_with_gps`]: PNG stores EXIF in a separate
/// `eXIf` chunk, so, like JPEG, the metadata layers onto the encoded pixels.
#[cfg(all(feature = "png", feature = "exif"))]
#[must_use]
pub fn png_with_gps() -> Bytes {
    let bytes = solid(4, 4, image::ImageFormat::Png);
    let mut exif = Exif::new();
    set_gps_latitude(&mut exif);
    Bytes::from(write(&exif, &bytes))
}

/// Whether `jpeg` bytes still carry a GPS latitude tag, to assert a strip.
#[cfg(feature = "exif")]
#[must_use]
pub fn has_gps(jpeg: &[u8]) -> bool {
    has_gps_latitude(jpeg)
}

/// Whether `png` bytes still carry a GPS latitude tag, to assert a strip.
#[cfg(feature = "exif")]
#[must_use]
pub fn has_gps_png(png: &[u8]) -> bool {
    has_gps_latitude(png)
}

/// Whether `tiff` bytes still carry a GPS latitude tag, to assert a strip.
#[cfg(feature = "exif")]
#[must_use]
pub fn has_gps_tiff(tiff: &[u8]) -> bool {
    has_gps_latitude(tiff)
}

/// Whether the image `bytes` carry a GPS latitude tag.
#[cfg(feature = "exif")]
fn has_gps_latitude(bytes: &[u8]) -> bool {
    ExifReader::new()
        .read(bytes)
        .is_ok_and(|(exif, _)| exif.entry(Tag::GPS_LATITUDE).is_some())
}

/// Whether `bytes` decode as a valid image, to assert an output is intact.
#[must_use]
pub fn is_valid_image(bytes: &[u8]) -> bool {
    image::load_from_memory(bytes).is_ok()
}
