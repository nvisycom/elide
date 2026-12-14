//! [`MockBackend`]: a stand-in NER backend.
//!
//! It serves tests, examples, and as a default before a real backend is
//! configured.

use elide_core::Result;
use elide_core::audit::recognition::ModelId;
use elide_core::backend::Backend;

use super::{NerRequest, NerResponse};

/// A NER backend that calls no model and answers every call with no spans.
///
/// Its answers name the model `mock-ner`.
///
/// Useful as a test stub, in examples that must run without a model, and as the
/// default NER backend when the operator wants the recognizer wired but isn't
/// ready to configure a real backend.
///
/// [`with_dropped_responses`] makes its `call_batch` return fewer responses
/// than requests, so a test can drive a consumer's response-count guard.
///
/// [`with_dropped_responses`]: Self::with_dropped_responses
#[derive(Debug, Default, Clone, Copy)]
pub struct MockBackend {
    /// How many trailing responses `call_batch` omits; `0` honors the contract.
    dropped: usize,
}

impl MockBackend {
    /// An empty mock backend: every call recognizes nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Make `call_batch` return `n` fewer responses than it got requests.
    ///
    /// It violates the one-response-per-request contract, to exercise a
    /// consumer's count guard.
    #[must_use]
    pub fn with_dropped_responses(mut self, n: usize) -> Self {
        self.dropped = n;
        self
    }
}

impl Backend for MockBackend {
    type Request = NerRequest;
    type Response = NerResponse;

    async fn call(&self, _request: Self::Request) -> Result<NerResponse> {
        Ok(empty())
    }

    async fn call_batch(&self, requests: Vec<Self::Request>) -> Result<Vec<NerResponse>> {
        let kept = requests.len().saturating_sub(self.dropped);
        Ok((0..kept).map(|_| empty()).collect())
    }
}

/// The mock's answer to any request: no spans.
fn empty() -> NerResponse {
    NerResponse::new(ModelId::new("mock-ner"), Vec::new())
}
