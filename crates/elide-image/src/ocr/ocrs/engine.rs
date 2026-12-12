//! The `ocrs` engine layer: everything that touches `ocrs` and `rten`.
//!
//! This layer owns *all* interaction with the `ocrs` recognizer and the RTen
//! runtime, so the backend layer ([`super`]) never has to. It locates and loads
//! the two model files (the [`OCRS_MODELS_DIR_ENV`] directory and the file names
//! within it, as produced by `scripts/install/ocrs.sh`), runs the detect ->
//! find-lines -> recognize pipeline over an image, and adapts the recognizer's
//! `ocrs`/`rten` output (`TextLine`, `Rect<i32>`) into the core layout types
//! ([`LayoutRegion`]/[`ImageLocation`]).
//!
//! [`Engine::recognize`] is the whole seam: bytes in, elide [`LayoutRegion`]s
//! out, no `ocrs` or `rten` type crossing it.

use std::path::{Path, PathBuf};

use elide_core::{Error, Result};
use ocrs::{ImageSource, OcrEngine, OcrEngineParams, TextItem, TextLine};
use rten_imageproc::Rect;

use crate::modality::{ImageLocation, LayoutRegion};
use crate::primitive::{BoundingBox, Dimensions, Point};

/// The environment variable naming the directory of the two `ocrs` models.
///
/// Read by [`OcrsBackend::from_env`].
///
/// [`OcrsBackend::from_env`]: super::OcrsBackend::from_env
pub const OCRS_MODELS_DIR_ENV: &str = "ELIDE_OCRS_MODELS_DIR";

/// File name of the text-detection model within the models directory (the
/// `.onnx` the download script fetches; RTen no longer reads the older `.rten`
/// format unless its `rten_format` feature is on).
const DETECTION_MODEL: &str = "text-detection.onnx";
/// File name of the text-recognition model within the models directory.
const RECOGNITION_MODEL: &str = "text-recognition.onnx";

/// The loaded `ocrs` recognizer, wrapping the RTen-backed [`OcrEngine`].
///
/// This is the only type that touches `ocrs`/`rten`: it is constructed from
/// model files and exposes a single elide-shaped operation, [`recognize`], so
/// the backend can offload it and adapt nothing.
///
/// [`recognize`]: Self::recognize
pub(super) struct Engine {
    engine: OcrEngine,
}

impl Engine {
    /// Load the detection and recognition models from explicit file paths.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Configuration`] if a
    /// model file cannot be read or is not a valid RTen model, or the engine
    /// cannot be initialised.
    ///
    /// [`ErrorKind::Configuration`]: elide_core::ErrorKind::Configuration
    pub(super) fn new(detection_model: &Path, recognition_model: &Path) -> Result<Self> {
        let detection = load_model(detection_model, "detection")?;
        let recognition = load_model(recognition_model, "recognition")?;
        let engine = OcrEngine::new(OcrEngineParams {
            detection_model: Some(detection),
            recognition_model: Some(recognition),
            ..Default::default()
        })
        .map_err(|e| Error::configuration(format!("init OCR engine: {e}")))?;
        Ok(Self { engine })
    }

    /// Load the two models from `dir`, expecting [`DETECTION_MODEL`] and
    /// [`RECOGNITION_MODEL`] (as produced by `scripts/install/ocrs.sh`).
    ///
    /// # Errors
    ///
    /// As [`new`].
    ///
    /// [`new`]: Self::new
    pub(super) fn from_models_dir(dir: &Path) -> Result<Self> {
        Self::new(&dir.join(DETECTION_MODEL), &dir.join(RECOGNITION_MODEL))
    }

    /// Resolve the models directory from [`OCRS_MODELS_DIR_ENV`] and load it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::CapabilityUnavailable`]
    /// if the variable is unset (the models are not installed), otherwise as
    /// [`new`].
    ///
    /// [`ErrorKind::CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
    /// [`new`]: Self::new
    pub(super) fn from_env() -> Result<Self> {
        let dir = std::env::var_os(OCRS_MODELS_DIR_ENV).ok_or_else(|| {
            Error::capability_unavailable(format!(
                "{OCRS_MODELS_DIR_ENV} is not set; OCR models are not installed"
            ))
        })?;
        Self::from_models_dir(&PathBuf::from(dir))
    }

    /// Recognize `image` bytes (any format the `image` crate decodes) into
    /// layout blocks, one per recognized text line.
    ///
    /// Synchronous and CPU-bound with no await points, the backend runs it on a
    /// worker thread. Every `ocrs`/`rten` type stays inside this call.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if
    /// the image cannot be decoded, or
    /// [`ErrorKind::Processing`] if the
    /// recognition pipeline fails.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    /// [`ErrorKind::Processing`]: elide_core::ErrorKind::Processing
    pub(super) fn recognize(&self, image: &[u8]) -> Result<Vec<LayoutRegion>> {
        // Decode to RGB8; ocrs takes raw interleaved pixels plus dimensions.
        let decoded = image::load_from_memory(image)
            .map_err(|e| Error::malformed(format!("decode OCR image: {e}")))?
            .to_rgb8();
        let (width, height) = decoded.dimensions();
        let source = ImageSource::from_bytes(decoded.as_raw(), (width, height))
            .map_err(|e| Error::malformed(format!("OCR image source: {e}")))?;

        let input = self
            .engine
            .prepare_input(source)
            .map_err(|e| Error::processing(format!("OCR prepare input: {e}")))?;
        let word_rects = self
            .engine
            .detect_words(&input)
            .map_err(|e| Error::processing(format!("OCR detect words: {e}")))?;
        let line_rects = self.engine.find_text_lines(&input, &word_rects);
        let lines = self
            .engine
            .recognize_text(&input, &line_rects)
            .map_err(|e| Error::processing(format!("OCR recognize: {e}")))?;

        Ok(lines
            .into_iter()
            .flatten()
            .flat_map(line_to_regions)
            .collect())
    }
}

/// Load one RTen model file, naming its `role` in any error.
fn load_model(path: &Path, role: &str) -> Result<rten::Model> {
    rten::Model::load_file(path)
        .map_err(|e| Error::configuration(format!("load OCR {role} model {}: {e}", path.display())))
}

/// Convert one recognized `ocrs` text line into its per-word [`LayoutRegion`]s,
/// in reading order. Empty (whitespace-only) words are dropped, so a blank line
/// yields nothing.
fn line_to_regions(line: TextLine) -> Vec<LayoutRegion> {
    // ocrs does not expose a per-word confidence today, so regions carry none.
    line.words()
        .filter_map(|word| {
            let text = word.to_string();
            (!text.is_empty())
                .then(|| LayoutRegion::new(rect_to_location(word.bounding_rect()), text))
        })
        .collect()
}

/// Map an `ocrs` pixel-space bounding rectangle (integer pixels of the input
/// image) to an [`ImageLocation`].
fn rect_to_location(rect: Rect<i32>) -> ImageLocation {
    let origin = Point::new(f64::from(rect.left()), f64::from(rect.top()));
    ImageLocation::new(BoundingBox::from_origin(
        origin,
        Dimensions::new(f64::from(rect.width()), f64::from(rect.height())),
    ))
}

#[cfg(test)]
mod tests {
    use ocrs::TextChar;

    use super::*;

    /// A `TextChar` at pixel column `x`, one unit wide, on a unit-tall row.
    fn glyph(ch: char, x: i32) -> TextChar {
        TextChar {
            char: ch,
            rect: Rect::from_tlhw(0, x, 1, 1),
        }
    }

    /// Build a `TextLine` from a string, one glyph per char at successive
    /// columns (a space is a word boundary, as ocrs infers).
    fn line(text: &str) -> TextLine {
        TextLine::new(
            text.chars()
                .enumerate()
                .map(|(i, ch)| glyph(ch, i as i32))
                .collect(),
        )
    }

    #[test]
    fn maps_a_line_to_per_word_regions() {
        let regions = line_to_regions(line("Call Alice"));
        // One region per word, each with its own box.
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].text, "Call");
        assert_eq!(regions[1].text, "Alice");
        // "Call" spans columns 0..4.
        assert_eq!(regions[0].region.bounding_box.min.x, 0.0);
        assert_eq!(regions[0].region.bounding_box.max.x, 4.0);
        // "Alice" starts at column 5.
        assert_eq!(regions[1].region.bounding_box.min.x, 5.0);
    }

    #[test]
    fn rect_maps_to_pixel_location() {
        let loc = rect_to_location(Rect::from_tlhw(3, 7, 4, 5));
        assert_eq!(loc.bounding_box.min.x, 7.0);
        assert_eq!(loc.bounding_box.min.y, 3.0);
        assert_eq!(loc.bounding_box.max.x, 12.0);
        assert_eq!(loc.bounding_box.max.y, 7.0);
    }
}
