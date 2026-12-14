//! [`MockBackend`]: a stand-in OCR backend.
//!
//! It serves tests, examples, and as a default before a real backend is
//! configured.

use elide_core::Result;
use elide_core::audit::recognition::ModelId;
use elide_core::backend::Backend;

use super::{OcrRequest, OcrResponse};
use crate::modality::LayoutRegion;

/// Mock OCR backend: returns a fixed set of regions on every call.
///
/// Empty by default ([`new`] / [`default`]), the no-op stub examples and
/// offline wiring rely on, recognizing nothing. Give it canned regions with
/// [`with`] to have every call enrich with the same [`Layout`], for tests that
/// need a real artifact to read back.
///
/// [`Layout`]: crate::modality::Layout
/// [`new`]: Self::new
/// [`default`]: Default::default
/// [`with`]: Self::with
#[derive(Debug, Default, Clone)]
pub struct MockBackend {
    regions: Vec<LayoutRegion>,
    /// How many trailing responses `call_batch` omits; `0` honors the contract.
    dropped: usize,
}

impl MockBackend {
    /// An empty mock backend: every call recognizes nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A mock backend that recognizes every image as the same `regions`.
    ///
    /// The enricher stamps the same [`Layout`] onto each request.
    ///
    /// [`Layout`]: crate::modality::Layout
    #[must_use]
    pub fn with(regions: Vec<LayoutRegion>) -> Self {
        Self {
            regions,
            dropped: 0,
        }
    }

    /// Make `call_batch` return `n` fewer responses than requests, violating
    /// the one-response-per-request contract, to exercise the enricher's count
    /// guard.
    #[must_use]
    pub fn with_dropped_responses(mut self, n: usize) -> Self {
        self.dropped = n;
        self
    }
}

impl Backend for MockBackend {
    type Request = OcrRequest;
    type Response = OcrResponse;

    async fn call(&self, _request: Self::Request) -> Result<OcrResponse> {
        Ok(self.answer())
    }

    async fn call_batch(&self, requests: Vec<Self::Request>) -> Result<Vec<OcrResponse>> {
        let kept = requests.len().saturating_sub(self.dropped);
        Ok((0..kept).map(|_| self.answer()).collect())
    }
}

impl MockBackend {
    /// The mock's answer to any request: its canned regions, from the model
    /// `mock-ocr`.
    fn answer(&self) -> OcrResponse {
        OcrResponse::new(ModelId::new("mock-ocr"), self.regions.clone())
    }
}
