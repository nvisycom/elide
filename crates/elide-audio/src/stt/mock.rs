//! [`MockBackend`]: a stand-in STT backend.
//!
//! It serves tests, examples, and as a default before a real backend is
//! configured.

use elide_core::Result;
use elide_core::audit::recognition::ModelId;
use elide_core::backend::Backend;

use super::{SttRequest, SttResponse};
use crate::modality::TranscriptSegment;

/// Mock STT backend: returns a fixed set of segments on every call.
///
/// Empty by default ([`new`] / [`default`]), the no-op stub examples and
/// offline wiring rely on, transcribing nothing. Give it canned segments with
/// [`with`] to have every call enrich with the same [`Transcription`], for
/// tests that need a real artifact to read back.
///
/// [`Transcription`]: crate::modality::Transcription
/// [`new`]: Self::new
/// [`default`]: Default::default
/// [`with`]: Self::with
#[derive(Debug, Default, Clone)]
pub struct MockBackend {
    segments: Vec<TranscriptSegment>,
    /// How many trailing responses `call_batch` omits; `0` honors the contract.
    dropped: usize,
}

impl MockBackend {
    /// An empty mock backend: every call transcribes nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A mock backend that transcribes every clip as the same `segments`.
    ///
    /// The enricher stamps the same [`Transcription`] onto each request.
    ///
    /// [`Transcription`]: crate::modality::Transcription
    #[must_use]
    pub fn with(segments: Vec<TranscriptSegment>) -> Self {
        Self {
            segments,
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
    type Request = SttRequest;
    type Response = SttResponse;

    async fn call(&self, _request: Self::Request) -> Result<SttResponse> {
        Ok(self.answer())
    }

    async fn call_batch(&self, requests: Vec<Self::Request>) -> Result<Vec<SttResponse>> {
        let kept = requests.len().saturating_sub(self.dropped);
        Ok((0..kept).map(|_| self.answer()).collect())
    }
}

impl MockBackend {
    /// The mock's answer to any request: its canned segments, from the model
    /// `mock-stt`.
    fn answer(&self) -> SttResponse {
        SttResponse::new(ModelId::new("mock-stt"), self.segments.clone())
    }
}
