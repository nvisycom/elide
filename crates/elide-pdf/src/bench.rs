//! Each layer of the codec, one call apiece, for the `codec` benchmarks.
//!
//! Not an API: the layers are crate-private, and this module reaches them only
//! so a benchmark can time each alone. It is behind the `bench` feature, hidden
//! from the docs, and changes with the layers it calls.
//!
//! Decoding runs [`open`], [`Opened::rebuild`], [`Opened::images`] and
//! [`Opened::attachments`], then [`Opened::text`]; encoding redacts an
//! [`Opened::edit`] of the rebuilt document, [`Editing::finish`]es it, and
//! [`Opened::check`]s what was written.

use elide_core::Result;

use crate::content::attachment::Attachments;
use crate::content::image::{ImageId, ImageRedaction, Images};
use crate::content::text::{Detection, Text, TextBlock, TextRedaction};
use crate::pdf::reader::parse_content;
use crate::pdf::{Edit, Pdf};
use crate::sanitize::{Check, Rebuild};

/// An opened document.
#[derive(Debug, Clone)]
pub struct Opened(Pdf);

/// Open `bytes`: load the object graph and resolve font encodings.
///
/// # Errors
///
/// As decoding fails on a document that can't be read.
pub fn open(bytes: &[u8]) -> Result<Opened> {
    Pdf::open(bytes).map(Opened)
}

/// Parse a content stream, returning how many operations it holds.
///
/// # Errors
///
/// If the stream can't be parsed.
pub fn parse(content: &[u8]) -> Result<usize> {
    Ok(parse_content(content)?.operations.len())
}

impl Opened {
    /// Rebuild the document without its hidden content, as decoding does before
    /// anything reads it.
    ///
    /// # Errors
    ///
    /// As decoding fails on a document the rebuild refuses.
    pub fn rebuild(&self) -> Result<Opened> {
        Ok(Opened(self.0.read(Rebuild::default())?.pdf))
    }

    /// Surface the images, returning their ids.
    ///
    /// # Errors
    ///
    /// If an image can't be read.
    pub fn images(&self) -> Result<SurfacedImages> {
        Ok(SurfacedImages(
            self.0
                .read(Images)?
                .into_iter()
                .map(|image| image.id)
                .collect(),
        ))
    }

    /// Surface the attached files, returning how many there are.
    ///
    /// # Errors
    ///
    /// If an attachment can't be read.
    pub fn attachments(&self) -> Result<usize> {
        Ok(self.0.read(Attachments)?.len())
    }

    /// Read the text layer: each page's text and the geometry of its glyphs.
    ///
    /// # Errors
    ///
    /// If a page's text can't be read.
    pub fn text(&self) -> Result<TextLayer> {
        self.0.read(Text).map(TextLayer)
    }

    /// Each page's content, decompressed, as [`parse`] reads it.
    pub fn contents(&self) -> Vec<Vec<u8>> {
        let doc = self.0.doc();
        doc.get_pages()
            .into_values()
            .map(|id| doc.get_page_content(id))
            .collect()
    }

    /// An edit of this document, the copy redactions are written into.
    pub fn edit(&self) -> Editing {
        Editing(self.0.edit())
    }

    /// Check a written document the way encoding validates its output.
    ///
    /// # Errors
    ///
    /// If the document carries what the rebuild removes.
    pub fn check(&self) -> Result<()> {
        Pdf::open(&self.0.bytes())?.read(Check::default())
    }

    /// The document's bytes.
    pub fn bytes(&self) -> Vec<u8> {
        self.0.bytes().to_vec()
    }
}

/// The surfaced images of a document, by id.
#[derive(Debug, Clone)]
pub struct SurfacedImages(Vec<ImageId>);

impl SurfacedImages {
    /// How many images there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A document's text layer.
#[derive(Debug, Clone)]
pub struct TextLayer(Vec<TextBlock>);

impl TextLayer {
    /// The size of the text, in bytes.
    pub fn len(&self) -> usize {
        self.0.iter().map(|block| block.text.len()).sum()
    }

    /// Whether there is no text.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A detection of every word of at least `shortest` characters, a redaction
    /// load shaped like real findings.
    pub fn words(&self, shortest: usize) -> Words {
        let mut detections = Vec::new();
        for block in &self.0 {
            let mut start = None;
            let chars = block.text.chars().chain([' ']).enumerate();
            for (at, c) in chars {
                match (c.is_alphanumeric(), start) {
                    (true, None) => start = Some(at),
                    (false, Some(from)) => {
                        if at - from >= shortest {
                            detections.push(Detection::new(block.page, from..at));
                        }
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        Words(detections)
    }
}

/// Text detections to redact.
#[derive(Debug, Clone)]
pub struct Words(Vec<Detection>);

impl Words {
    /// How many there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A copy of a document being redacted.
#[derive(Debug, Clone)]
pub struct Editing(Edit);

impl Editing {
    /// Delete the glyphs of `words`, read from `source`'s `layer`.
    ///
    /// # Errors
    ///
    /// If a word can't be deleted.
    pub fn redact_text(&mut self, source: &Opened, layer: &TextLayer, words: &Words) -> Result<()> {
        self.0.redact(TextRedaction {
            source: &source.0,
            blocks: &layer.0,
            detections: &words.0,
        })
    }

    /// Remove every image of `images`.
    ///
    /// # Errors
    ///
    /// If an image can't be removed.
    pub fn remove_images(&mut self, images: &SurfacedImages) -> Result<()> {
        self.0.redact(ImageRedaction {
            replaced: &[],
            removed: &images.0,
        })
    }

    /// Save the edit as a new document.
    ///
    /// # Errors
    ///
    /// If the document can't be written.
    pub fn finish(self) -> Result<Opened> {
        self.0.finish().map(Opened)
    }
}
