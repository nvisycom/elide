//! [`SttEnricher`]: transcribe an audio clip for the text recognizers.
//!
//! It stamps the transcript onto the call so the text recognizers can read it.
//! The speech-to-text counterpart to language detection: it produces no
//! entities, it *enriches*. On each call it transcribes the [`AudioData`] bytes
//! through its STT backend and stamps the resulting [`Transcription`] onto the
//! call as `Audio`'s [`artifact`]. Recognizers running afterward read the
//! transcript text and resolve each match back to the audio time it was spoken
//! in (see [`Audio`]'s [`TextRecognizable`] impl).
//!
//! [`AudioData`]: crate::modality::AudioData
//! [`artifact`]: elide_core::recognition::Subject::artifact
//! [`Audio`]: crate::modality::Audio
//! [`TextRecognizable`]: elide_core::modality::TextRecognizable

use elide_core::backend::{Backend, BackendBatchExt};
use elide_core::enrichment::Enricher;
use elide_core::recognition::{Context, Subject};
use elide_core::{Component, Result};
use hipstr::HipStr;

#[cfg(any(test, feature = "mocks"))]
use super::MockBackend;
use super::{SttRequest, SttResponse};
use crate::modality::{Audio, Transcription};

/// An [`Enricher<Audio>`] that transcribes each clip through an STT backend.
///
/// Generic over its backend `B`: any [`Backend`] whose request is
/// [`SttRequest`] and whose response is [`SttResponse`].
///
/// Stamps the resulting [`Transcription`] onto the call's artifact. Registered
/// on an `Analyzer<Audio>` ahead of its recognizers, the same way a language
/// detector is registered on a text analyzer. `B` may be a decorated backend.
#[derive(Clone, Component)]
pub struct SttEnricher<B = ()> {
    /// Enricher name, its id; the crate name unless set.
    #[component(name)]
    name: HipStr<'static>,
    /// Backend that transcribes the clip.
    backend: B,
}

impl<B> SttEnricher<B>
where
    B: Backend<Request = SttRequest, Response = SttResponse>,
{
    /// A transcription enricher over `backend`.
    ///
    /// Named after the crate until [`with_name`] sets another; set one when
    /// running more than one so their ids stay distinct.
    ///
    /// [`with_name`]: Self::with_name
    #[must_use]
    pub fn new(backend: B) -> Self {
        Self {
            name: HipStr::borrowed(env!("CARGO_PKG_NAME")),
            backend,
        }
    }

    /// Set the enricher name, surfaced as its id.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<HipStr<'static>>) -> Self {
        self.name = name.into();
        self
    }
}

#[cfg(any(test, feature = "mocks"))]
impl SttEnricher<MockBackend> {
    /// A transcription enricher over the no-op [`MockBackend`].
    ///
    /// [`MockBackend`]: super::MockBackend
    #[cfg_attr(docsrs, doc(cfg(feature = "mocks")))]
    #[must_use]
    pub fn mock() -> Self {
        Self::new(MockBackend::new())
    }
}

impl<B> SttEnricher<B> {
    /// This enricher's name — the one set with [`with_name`], or the crate name
    /// when unset.
    ///
    /// [`with_name`]: Self::with_name
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl<B> Enricher<Audio> for SttEnricher<B>
where
    B: Backend<Request = SttRequest, Response = SttResponse>,
{
    async fn enrich(&self, subject: &mut Subject<Audio>, ctx: &Context<'_>) -> Result<()> {
        // Already transcribed (a second enricher pass, or a restored artifact on
        // a re-run): leave it, so re-recognition never re-invokes the model.
        if subject.is_enriched() {
            return Ok(());
        }
        let request = stt_request(subject, ctx);
        let response = self.backend.call(request).await?;
        subject.set_artifact(Transcription::new(response.segments));
        Ok(())
    }

    async fn enrich_batch(
        &self,
        subjects: &mut [&mut Subject<Audio>],
        ctx: &Context<'_>,
    ) -> Result<()> {
        // One STT request per not-yet-transcribed subject, dispatched together;
        // the already-enriched ones (a re-run's restored transcripts) are skipped
        // so the model is never re-invoked. `targets` keeps the subject index
        // aligned with each request, so a response scatters back to the right
        // subject.
        let targets: Vec<usize> = subjects
            .iter()
            .enumerate()
            .filter(|(_, subject)| !subject.is_enriched())
            .map(|(index, _)| index)
            .collect();
        if targets.is_empty() {
            return Ok(());
        }
        let requests = targets
            .iter()
            .map(|&index| stt_request(subjects[index], ctx))
            .collect();
        let responses = self.backend.call_aligned(requests).await?;
        for (&index, response) in targets.iter().zip(responses) {
            subjects[index].set_artifact(Transcription::new(response.segments));
        }
        Ok(())
    }
}

/// Build the per-call STT request from a subject's decoded audio.
fn stt_request(subject: &Subject<Audio>, ctx: &Context<'_>) -> SttRequest {
    let data = subject.data();
    SttRequest {
        audio: data.bytes.clone(),
        format: data.format(),
        language: ctx.languages(subject).primary().cloned(),
        correlation_id: ctx.correlation_id(),
    }
}

// These tests build a real [`AudioData`] via the `test-util` module (with `wav`
// for the fixture encoder).
#[cfg(all(test, feature = "test-util", feature = "wav"))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use elide_core::audit::recognition::ModelId;
    use elide_core::backend::Backend;
    use elide_core::modality::TextRecognizable;
    use elide_core::recognition::Scope;
    use elide_core::{Component, ErrorKind};

    use super::*;
    use crate::modality::{TranscriptSegment, TranscriptWord};
    use crate::primitive::TimeSpan;
    use crate::stt::SttResponse;
    use crate::test_util;

    /// A fixed two-word segment with timings the enricher stamps as a
    /// `Transcription`.
    fn canned_segment() -> TranscriptSegment {
        TranscriptSegment::new(TimeSpan::from_millis(0, 900), "hi Alice").with_words(vec![
            TranscriptWord::new(TimeSpan::from_millis(0, 300), "hi"),
            TranscriptWord::new(TimeSpan::from_millis(300, 900), "Alice"),
        ])
    }

    #[tokio::test]
    async fn enrich_stamps_a_readable_transcript() {
        let enricher = SttEnricher::new(MockBackend::with(vec![canned_segment()])).with_name("stt");
        // A set name flows through to the id; unnamed falls back to the crate.
        assert_eq!(enricher.id().name, "stt");
        assert_eq!(
            SttEnricher::new(MockBackend::new()).id().name,
            env!("CARGO_PKG_NAME")
        );

        let data = test_util::blank_audio_data();
        let scope = Scope::new();
        let ctx = Context::new(&scope);
        let mut subject = Subject::new(data);

        enricher.enrich(&mut subject, &ctx).await.unwrap();

        // Recognizers read the transcript from the call's artifact.
        assert_eq!(
            Audio::as_text(subject.data(), subject.artifact()),
            Some("hi Alice")
        );
        // "Alice" is at bytes 3..8; locate resolves it to the word's time.
        let loc = Audio::locate(3..8, subject.data(), subject.artifact()).expect("range resolves");
        assert_eq!(loc.span.start_millis(), 300);
        assert_eq!(loc.span.end_millis(), 900);
    }

    /// A spy STT backend that counts its calls and answers each with the canned
    /// segment, for asserting the enricher's self-skip on a re-run.
    #[derive(Clone, Default)]
    struct SttSpy {
        calls: Arc<AtomicUsize>,
    }

    impl SttSpy {
        /// How many times the backend was called.
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Backend for SttSpy {
        type Request = SttRequest;
        type Response = SttResponse;

        async fn call(&self, _request: Self::Request) -> Result<SttResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(SttResponse::new(
                ModelId::new("spy"),
                vec![canned_segment()],
            ))
        }
    }

    /// The re-run reuse: an enrich over a context already carrying an artifact
    /// (a restored `Transcription` from a prior report) skips the backend
    /// entirely, so re-recognition never re-invokes the STT model.
    #[tokio::test]
    async fn a_present_artifact_skips_the_backend() {
        let backend = SttSpy::default();
        let enricher = SttEnricher::new(backend.clone());
        let data = test_util::blank_audio_data();
        let scope = Scope::new();
        let ctx = Context::new(&scope);

        // First pass: empty artifact → the backend runs once.
        let mut subject = Subject::new(data.clone());
        enricher.enrich(&mut subject, &ctx).await.unwrap();

        // Re-run: seed the subject with the prior (restored) artifact. The
        // enricher self-skips, so transcribe is not called again, and the
        // seeded transcript is still readable.
        let restored = subject
            .artifact()
            .cloned()
            .expect("the first pass enriched");
        let mut subject = Subject::new(data).with_artifact(restored);
        enricher.enrich(&mut subject, &ctx).await.unwrap();
        assert_eq!(
            Audio::as_text(subject.data(), subject.artifact()),
            Some("hi Alice")
        );
        assert_eq!(backend.calls(), 1, "transcribed once across both passes");
    }

    /// A restored *empty* `Transcription`, a clip a prior pass transcribed to
    /// silence, still counts as enriched, so the backend is not called again.
    /// Guarding on artifact *presence* rather than emptiness is what makes this
    /// hold.
    #[tokio::test]
    async fn a_restored_empty_artifact_skips_the_backend() {
        let backend = SttSpy::default();
        let enricher = SttEnricher::new(backend.clone());
        let data = test_util::blank_audio_data();
        let scope = Scope::new();
        let ctx = Context::new(&scope);

        // Seed an empty Transcription, the recorded result of a prior pass that
        // found silence. The enricher must treat it as enriched and skip.
        let mut subject = Subject::new(data).with_artifact(Transcription::default());
        enricher.enrich(&mut subject, &ctx).await.unwrap();
        // A present-but-empty artifact reads as `Some("")`, not `None`: the clip
        // *was* enriched (to silence), which is distinct from never-transcribed.
        assert_eq!(Audio::as_text(subject.data(), subject.artifact()), Some(""));
        assert_eq!(
            backend.calls(),
            0,
            "the seeded (empty) artifact is enrichment"
        );
    }

    /// A backend that shorts the batch must error, not silently leave the tail
    /// subjects un-transcribed (and, downstream, their spoken PII undetected).
    #[tokio::test]
    async fn enrich_batch_rejects_a_short_response() {
        let enricher = SttEnricher::new(MockBackend::new().with_dropped_responses(1));
        let scope = Scope::new();
        let ctx = Context::new(&scope);
        let mut subjects = [
            Subject::new(test_util::blank_audio_data()),
            Subject::new(test_util::blank_audio_data()),
        ];

        let err = enricher
            .enrich_batch(&mut subjects.iter_mut().collect::<Vec<_>>(), &ctx)
            .await
            .expect_err("a short batch response is a contract violation");
        assert_eq!(err.kind(), ErrorKind::Provider);
    }
}
