//! Small in-memory PDF fixtures, behind the `test-util` feature.
//!
//! A downstream crate testing the PDF codec needs real documents carrying
//! embedded images, attachments, and metadata, and a way to check what an
//! encoded document still holds, without taking a direct dependency on `lopdf`
//! or `image`. These helpers build and inspect such fixtures so the test stays
//! in this crate's vocabulary.

mod builder;
#[cfg(test)]
pub(crate) mod corpus;
#[cfg(test)]
mod font;

use std::io::Cursor;

use ::image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use bytes::Bytes;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};

pub(crate) use self::builder::{DocBuilder, Page, type1};
#[cfg(test)]
pub(crate) use self::builder::{blank, encoded, shown, text, tm, to_unicode_cmap};
#[cfg(test)]
pub(crate) use self::font::{Cff, FontFile, Sfnt, Type1, embedding};
use crate::pdf::reader::DictionaryExt;

/// A one-page PDF drawing one 8x8 JPEG image (`DCTDecode`).
///
/// The kind whose stream is a file the image pipeline reads as it is.
#[must_use]
pub fn jpeg_image() -> Bytes {
    let image = Stream::new(image_dict(8, 8, Some("DCTDecode")), jpeg());
    drawing(vec![image], Vec::new())
}

/// A one-page PDF drawing one 2x2 image of raw RGB samples (`FlateDecode`).
///
/// The way every lossless image is stored.
#[must_use]
pub fn raw_image() -> Bytes {
    let mut image = Stream::new(image_dict(2, 2, None), vec![200; 12]);
    image.compress().expect("compress raw samples");
    drawing(vec![image], Vec::new())
}

/// A one-page scanned PDF: no text, one grey image over the whole page.
///
/// The image is 2x2, RGB `(200, 200, 200)`, drawn over the whole 100x100pt
/// page.
#[must_use]
pub fn scanned_image() -> Bytes {
    let mut image = Stream::new(image_dict(2, 2, None), vec![200; 12]);
    image.compress().expect("compress raw samples");
    drawing_scaled(vec![image], 100)
}

/// A one-page PDF drawing three images, two the image pipeline cannot read.
///
/// A fax-coded image (`CCITTFaxDecode`), a JPEG image, and an inline image; the
/// JPEG is the one it can read.
#[must_use]
pub fn unsurfaceable_images() -> Bytes {
    let fax = Stream::new(image_dict(8, 8, Some("CCITTFaxDecode")), vec![0; 4]);
    let jpeg = Stream::new(image_dict(8, 8, Some("DCTDecode")), jpeg());
    let inline = Operation::new(
        "BI",
        vec![Object::Stream(Stream::new(
            dictionary! { "W" => 1, "H" => 1, "BPC" => 8, "CS" => "G" },
            vec![0],
        ))],
    );
    drawing(vec![fax, jpeg], vec![inline])
}

/// A one-page PDF with an author in `/Info` and one attached file.
///
/// Its `/Info` names its author, `Jane Roe`, and it attaches one file,
/// `notes.txt`, holding `Jane Roe`.
#[must_use]
pub fn metadata_and_attachment() -> Bytes {
    let mut pdf = DocBuilder::new();
    let file = pdf.stream(
        dictionary! { "Type" => "EmbeddedFile" },
        b"Jane Roe".to_vec(),
    );
    let spec = pdf.add(dictionary! {
        "Type" => "Filespec",
        "F" => Object::string_literal("notes.txt"),
        "EF" => dictionary! { "F" => file },
    });
    let info = pdf.add(dictionary! { "Author" => Object::string_literal("Jane Roe") });
    pdf.page(Page::new())
        .catalog(
            "Names",
            dictionary! {
                "EmbeddedFiles" => dictionary! {
                    "Names" => vec![Object::string_literal("notes.txt"), spec.into()],
                },
            },
        )
        .trailer("Info", info);
    Bytes::from(pdf.bytes())
}

/// A one-page US Letter PDF whose text is placed as producers place it, in
/// Helvetica at 12 points, each line holding a value with text after it.
///
/// - `Reach alice.johnson@example.com with any questions.`: each word its own
///   text object, a word space after the last, as Chrome and Skia draw text.
/// - `Staging API runs at 192.168.1.42 for verification.`: one `TJ` array,
///   each word space a number, with no space glyph, as Word draws text.
/// - `The card 4111 1111 1111 1111 is on file.`: one `TJ` array justified, a
///   number stretching each space glyph.
/// - `Mail bob.stone@example.org today.`: text objects each flush after the
///   last, splitting the address in two.
#[must_use]
pub fn placed_text() -> Bytes {
    let content = b"BT /F1 12 Tf 72 700 Td (Reach) Tj ET \
        BT /F1 12 Tf 110.016 700 Td (alice.johnson@example.com) Tj ET \
        BT /F1 12 Tf 266.916 700 Td (with) Tj ET \
        BT /F1 12 Tf 291.588 700 Td (any) Tj ET \
        BT /F1 12 Tf 314.268 700 Td (questions.) Tj ET \
        BT /F1 12 Tf 72 680 Td [(Staging) -278 (API) -278 (runs) -278 (at) -278 \
            (192.168.1.42) -278 (for) -278 (verification.)] TJ ET \
        BT /F1 12 Tf 72 660 Td [(The ) -40 (card ) -40 (4111 1111 1111 1111 ) -40 (is ) \
            -40 (on ) -40 (file.)] TJ ET \
        BT /F1 12 Tf 72 640 Td (Mail ) Tj ET \
        BT /F1 12 Tf 97.332 640 Td (bob.stone@) Tj ET \
        BT /F1 12 Tf 162.216 640 Td (example.org) Tj ET \
        BT /F1 12 Tf 228.24 640 Td ( today.) Tj ET";
    let mut pdf = DocBuilder::new();
    let page = Page::new()
        .size(612, 792)
        .font("F1", type1("Helvetica"))
        .content(content.to_vec());
    pdf.page(page);
    Bytes::from(pdf.bytes())
}

/// A one-page PDF whose `/Info` holds its creation date,
/// `D:20240102030405+01'00'`.
#[must_use]
pub fn dated() -> Bytes {
    let mut pdf = DocBuilder::new();
    let info = pdf.add(dictionary! {
        "CreationDate" => Object::string_literal("D:20240102030405+01'00'"),
    });
    pdf.page(Page::new()).trailer("Info", info);
    Bytes::from(pdf.bytes())
}

/// The stream bytes of every image XObject in `pdf`, to assert on them.
///
/// # Panics
///
/// Panics if `pdf` is not a readable PDF.
#[must_use]
pub fn images(pdf: &[u8]) -> Vec<Bytes> {
    streams(pdf, |doc, dict| dict.is_subtype(doc, b"Image"))
}

/// The decoded samples of every image in `pdf`, to assert on its pixels.
///
/// # Panics
///
/// Panics if `pdf` is not a readable PDF or an image cannot be decoded.
#[must_use]
pub fn image_samples(pdf: &[u8]) -> Vec<Bytes> {
    let doc = Document::load_mem(pdf).expect("a readable PDF");
    doc.objects
        .values()
        .filter_map(|object| match object {
            Object::Stream(stream) if stream.dict.is_subtype(&doc, b"Image") => {
                let samples = stream
                    .decompressed_content()
                    .unwrap_or_else(|_| stream.content.clone());
                Some(Bytes::from(samples))
            }
            _ => None,
        })
        .collect()
}

/// The stream bytes of every embedded file in `pdf`, to assert on them.
///
/// # Panics
///
/// Panics if `pdf` is not a readable PDF.
#[must_use]
pub fn attachments(pdf: &[u8]) -> Vec<Bytes> {
    streams(pdf, |doc, dict| dict.is_type(doc, b"EmbeddedFile"))
}

/// Whether any page of `pdf` still draws an image, as XObject or inline.
///
/// An XObject (`Do`) or an inline image (`BI`).
///
/// # Panics
///
/// Panics if `pdf` is not a readable PDF or a page's content cannot be decoded.
#[must_use]
pub fn draws_images(pdf: &[u8]) -> bool {
    let doc = Document::load_mem(pdf).expect("a readable PDF");
    doc.get_pages().into_values().any(|page| {
        let content = Content::decode(&doc.get_page_content(page)).expect("page content");
        content
            .operations
            .iter()
            .any(|operation| matches!(operation.operator.as_str(), "Do" | "BI"))
    })
}

/// A one-page PDF that draws each of `images` (named `Im1`, `Im2`, …), then
/// runs the `extra` operations.
fn drawing(images: Vec<Stream>, extra: Vec<Operation>) -> Bytes {
    page_of(images, extra, None)
}

/// A one-page PDF that draws each of `images` scaled to `size` points square.
fn drawing_scaled(images: Vec<Stream>, size: i64) -> Bytes {
    page_of(images, Vec::new(), Some(size))
}

/// A one-page PDF that draws each of `images`, scaled to `size` points square
/// when given, then runs the `extra` operations.
fn page_of(images: Vec<Stream>, extra: Vec<Operation>, size: Option<i64>) -> Bytes {
    let mut pdf = DocBuilder::with_version("1.5");
    let mut page = Page::new().size(100, 100);
    let mut operations = Vec::new();
    for (index, image) in images.into_iter().enumerate() {
        let id = pdf.add(image);
        let name = format!("Im{}", index + 1);
        page = page.xobject(&name, id);
        if let Some(size) = size {
            operations.push(Operation::new("q", vec![]));
            operations.push(Operation::new(
                "cm",
                vec![
                    size.into(),
                    0.into(),
                    0.into(),
                    size.into(),
                    0.into(),
                    0.into(),
                ],
            ));
        }
        operations.push(Operation::new("Do", vec![Object::Name(name.into_bytes())]));
        if size.is_some() {
            operations.push(Operation::new("Q", vec![]));
        }
    }
    operations.extend(extra);
    pdf.page(page.ops(operations));
    Bytes::from(pdf.bytes())
}

/// An image XObject dictionary of `width` x `height` 8-bit RGB samples, stored
/// with `filter` (or none).
fn image_dict(width: i64, height: i64, filter: Option<&str>) -> Dictionary {
    let mut dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => width,
        "Height" => height,
        "ColorSpace" => "DeviceRGB",
        "BitsPerComponent" => 8,
    };
    if let Some(filter) = filter {
        dict.set("Filter", Object::Name(filter.as_bytes().to_vec()));
    }
    dict
}

/// An 8x8 white JPEG file.
fn jpeg() -> Vec<u8> {
    let image = RgbImage::from_pixel(8, 8, Rgb([255, 255, 255]));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut out, ImageFormat::Jpeg)
        .expect("encode JPEG fixture");
    out.into_inner()
}

/// The bytes of every stream in `pdf` whose dictionary `matches`.
fn streams(pdf: &[u8], matches: impl Fn(&Document, &Dictionary) -> bool) -> Vec<Bytes> {
    let doc = Document::load_mem(pdf).expect("a readable PDF");
    doc.objects
        .values()
        .filter_map(|object| match object {
            Object::Stream(stream) if matches(&doc, &stream.dict) => {
                Some(Bytes::from(stream.content.clone()))
            }
            _ => None,
        })
        .collect()
}

/// A one-page PDF attaching `files`, each `(name, bytes)`, each under its own
/// kid of the `/EmbeddedFiles` tree.
#[cfg(test)]
pub(crate) fn with_attachments(files: &[(&str, &[u8])]) -> Bytes {
    let mut pdf = DocBuilder::new();
    let mut kids = Vec::new();
    for (name, bytes) in files {
        let mut stream = Stream::new(
            dictionary! {
                "Type" => "EmbeddedFile",
                "Params" => dictionary! { "Size" => bytes.len() as i64 },
            },
            bytes.to_vec(),
        );
        stream.compress().expect("compress an attached file");
        let stream = pdf.add(stream);
        let spec = pdf.add(dictionary! {
            "Type" => "Filespec",
            "F" => Object::string_literal(*name),
            "EF" => dictionary! { "F" => stream },
        });
        let kid = pdf.add(dictionary! {
            "Names" => vec![Object::string_literal(*name), spec.into()],
        });
        kids.push(Object::Reference(kid));
    }
    pdf.page(Page::new()).catalog(
        "Names",
        dictionary! { "EmbeddedFiles" => dictionary! { "Kids" => kids } },
    );
    Bytes::from(pdf.bytes())
}

/// Give `doc` a page tree of `pages`, each made a `/Page` under it, and a
/// catalog over the tree; each page's id, in order.
pub(crate) fn with_pages(
    doc: &mut Document,
    pages: impl IntoIterator<Item = Dictionary>,
) -> Vec<ObjectId> {
    let tree = doc.new_object_id();
    let ids: Vec<ObjectId> = pages
        .into_iter()
        .map(|mut page| {
            page.set("Type", "Page");
            page.set("Parent", tree);
            doc.add_object(page)
        })
        .collect();
    let kids: Vec<Object> = ids.iter().map(|&id| id.into()).collect();
    let count = kids.len() as i64;
    doc.objects.insert(
        tree,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    doc.trailer.set("Root", catalog);
    ids
}
