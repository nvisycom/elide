//! [`OcrsBackend`]: an OCR backend backed by the pure-Rust `ocrs` engine.
//!
//! Built in two layers. The [`engine`] layer owns everything `ocrs` and `rten`:
//! loading the two model files and running the recognition pipeline, exposing a
//! single elide-shaped [`Engine::recognize`] that
//! takes image bytes and returns core [`LayoutRegion`]s. This backend layer holds
//! only elide concerns: the [`Backend`] impl,
//! the model its responses name, and the async offload of the CPU-bound engine call, no
//! `ocrs`/`rten` type appears here.
//!
//! Construct once (loading the models is not cheap) via
//! [`OcrsBackend::from_env`] or [`OcrsBackend::from_models_dir`], and share the
//! result.
//!
//! [`LayoutRegion`]: crate::modality::LayoutRegion
//! [`Engine::recognize`]: engine::Engine::recognize

mod engine;

use std::path::Path;
use std::sync::Arc;

use elide_core::audit::recognition::ModelId;
use elide_core::backend::Backend;
use elide_core::{Error, Result};

use self::engine::Engine;
pub use self::engine::OCRS_MODELS_DIR_ENV;
use super::{OcrRequest, OcrResponse};

/// An OCR backend on the pure-Rust `ocrs` engine, with its models from disk.
///
/// Construct it once (loading the models is not cheap) and share it: it is
/// [`Clone`] over a shared `Arc<Engine>`, so clones are cheap, and it is
/// `Send + Sync`.
#[derive(Clone)]
pub struct OcrsBackend {
    engine: Arc<Engine>,
    /// The model each response names.
    model: ModelId,
}

impl std::fmt::Debug for OcrsBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OcrsBackend")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl OcrsBackend {
    /// Load the detection and recognition models from explicit file paths.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Configuration`] if a
    /// model file cannot be read or is not a valid RTen model, or the engine
    /// cannot be initialised.
    ///
    /// [`ErrorKind::Configuration`]: elide_core::ErrorKind::Configuration
    pub fn new(detection_model: &Path, recognition_model: &Path) -> Result<Self> {
        Ok(Self::wrap(Engine::new(detection_model, recognition_model)?))
    }

    /// Load the models from `dir`, expecting `text-detection.onnx` and
    /// `text-recognition.onnx` (as produced by `scripts/install/ocrs.sh`).
    ///
    /// # Errors
    ///
    /// As [`new`].
    ///
    /// [`new`]: Self::new
    pub fn from_models_dir(dir: &Path) -> Result<Self> {
        Ok(Self::wrap(Engine::from_models_dir(dir)?))
    }

    /// Load the models from the directory the [`OCRS_MODELS_DIR_ENV`] variable
    /// names.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::CapabilityUnavailable`]
    /// if the variable is unset (the models are not installed), otherwise as
    /// [`new`].
    ///
    /// [`ErrorKind::CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
    /// [`new`]: Self::new
    pub fn from_env() -> Result<Self> {
        Ok(Self::wrap(Engine::from_env()?))
    }

    /// Wrap a loaded engine as a backend.
    fn wrap(engine: Engine) -> Self {
        Self {
            engine: Arc::new(engine),
            model: ModelId::new(format!("ocrs {}", env!("CARGO_PKG_VERSION"))),
        }
    }
}

impl Backend for OcrsBackend {
    type Request = OcrRequest;
    type Response = OcrResponse;

    async fn call(&self, request: Self::Request) -> Result<OcrResponse> {
        // OCR inference is CPU-bound and has no await points; running it inline
        // would occupy the polling worker for the whole inference. Offload it to
        // a Rayon worker (runtime-neutral, no Tokio) and await the result over a
        // oneshot channel. The engine is shared via `Arc` and the request's image
        // bytes are moved in, so the closure owns everything it touches.
        let engine = Arc::clone(&self.engine);
        let (tx, rx) = futures::channel::oneshot::channel();
        rayon::spawn(move || {
            // Catch a panic inside the engine (an incompatible RTen model can
            // panic during recognition). The Rayon pool has no panic handler, so
            // an escaping panic would abort the whole process; convert it into a
            // recoverable error instead. `AssertUnwindSafe` is sound here: the
            // closure only borrows the shared engine and an owned image, and a
            // panic leaves nothing observably inconsistent.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                engine.recognize(&request.image)
            }))
            .unwrap_or_else(|_| Err(Error::processing("OCR engine panicked during recognition")));
            // The receiver is dropped only if the caller's future was cancelled;
            // nothing to do with the result then.
            let _ = tx.send(result);
        });
        let regions = rx
            .await
            .map_err(|_| Error::processing("OCR worker canceled before returning a result"))??;
        Ok(OcrResponse::new(self.model.clone(), regions))
    }
}
