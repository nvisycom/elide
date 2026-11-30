//! [`LabelScoped`]: a NER backend decorator that scopes a model to the labels
//! it can detect.
//!
//! Wraps any inner backend with the set of labels its model supports. A
//! zero-shot model is asked only for those of the requested labels it can find,
//! rather than the whole catalog, and spans outside the set are dropped:
//!
//! ```ignore
//! let backend = LabelScoped::new(inner, [
//!     builtins::PERSON_NAME.to_ref(),
//!     builtins::ADDRESS.to_ref(),
//! ]);
//! ```

use std::collections::HashSet;
use std::slice;

use async_trait::async_trait;
use elide_core::Result;
use elide_core::backend::Backend;
use elide_core::entity::{Label, LabelRef};

use crate::backend::{NerRequest, NerResponse};

const TARGET: &str = "elide_ner::backend::label_scoped";

/// A NER backend limited to the labels its model supports.
///
/// The recognizer asks for every label in the call's catalog; which of them a
/// model can detect is a property of the model, so it is declared here, on the
/// backend. On each call this decorator narrows the requested labels to the
/// supported ones, keeping their definitions and requested order, so a zero-shot
/// model is prompted with only what it can find: fewer labels make it faster
/// and more accurate, and keep the prompt within its input limit. A request
/// left with no supported label is forwarded asking for none, which the backend
/// answers with no spans without calling its model
/// ([`NerRequest::wants_nothing`]). Spans the model returns outside the set are
/// dropped.
///
/// A request with no labels (an empty catalog, a fixed-label model's path)
/// passes through, and only its spans are filtered.
///
/// Being a backend itself, it composes with the other decorators, and gives
/// each route of a `LanguageRouted` its own label set when the models behind
/// them support different labels.
#[derive(Debug, Clone)]
pub struct LabelScoped<B> {
    inner: B,
    labels: HashSet<LabelRef>,
}

impl<B> LabelScoped<B> {
    /// Limit `inner` to `labels`.
    pub fn new(inner: B, labels: impl IntoIterator<Item = LabelRef>) -> Self {
        Self {
            inner,
            labels: labels.into_iter().collect(),
        }
    }

    /// The labels the model supports.
    pub fn labels(&self) -> &HashSet<LabelRef> {
        &self.labels
    }

    /// Borrow the wrapped backend.
    pub fn inner(&self) -> &B {
        &self.inner
    }

    /// The labels of `request` the model supports, in their requested order;
    /// `None` when it requests none.
    fn narrow_request(&self, request: &NerRequest<'_>) -> Option<Vec<Label>> {
        let requested = request.labels?;
        let narrowed: Vec<Label> = requested
            .iter()
            .filter(|label| self.labels.contains(&label.to_ref()))
            .cloned()
            .collect();
        if narrowed.is_empty() && !requested.is_empty() {
            tracing::debug!(
                target: TARGET,
                requested = requested.len(),
                "no requested label is supported; the request asks for none",
            );
        }
        Some(narrowed)
    }

    /// Drop every span outside the supported set from `responses`.
    fn filter(&self, responses: &mut [NerResponse]) {
        let mut dropped = 0;
        for response in responses {
            let before = response.spans.len();
            response
                .spans
                .retain(|span| self.labels.contains(&span.label));
            dropped += before - response.spans.len();
        }
        if dropped > 0 {
            tracing::debug!(target: TARGET, dropped, "dropped spans outside the supported labels");
        }
    }
}

#[async_trait]
impl<B> Backend for LabelScoped<B>
where
    B: for<'a> Backend<Request<'a> = NerRequest<'a>, Response = NerResponse>,
{
    type Request<'a> = NerRequest<'a>;
    type Response = NerResponse;

    async fn call(&self, request: NerRequest<'_>) -> Result<NerResponse> {
        let narrowed = self.narrow_request(&request);
        let request = NerRequest {
            labels: narrowed.as_deref(),
            ..request
        };
        let mut response = self.inner.call(request).await?;
        self.filter(slice::from_mut(&mut response));
        Ok(response)
    }

    async fn call_batch(&self, requests: Vec<NerRequest<'_>>) -> Result<Vec<NerResponse>> {
        let narrowed: Vec<Option<Vec<Label>>> = requests
            .iter()
            .map(|request| self.narrow_request(request))
            .collect();
        let requests = requests
            .into_iter()
            .zip(&narrowed)
            .map(|(request, labels)| NerRequest {
                labels: labels.as_deref(),
                ..request
            })
            .collect();
        let mut responses = self.inner.call_batch(requests).await?;
        self.filter(&mut responses);
        Ok(responses)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use elide_core::entity::audit::recognition::ModelId;
    use elide_core::entity::builtins;
    use elide_core::primitive::{Confidence, LanguageTag};

    use super::*;
    use crate::backend::NerSpan;

    /// A backend that records the label names it was asked for and returns one
    /// span per label in `emits`, or none when asked for no labels.
    #[derive(Default)]
    struct Recording {
        asked: Mutex<Vec<Option<Vec<String>>>>,
        emits: Vec<LabelRef>,
    }

    #[async_trait]
    impl Backend for Recording {
        type Request<'a> = NerRequest<'a>;
        type Response = NerResponse;

        async fn call(&self, request: NerRequest<'_>) -> Result<NerResponse> {
            self.asked
                .lock()
                .unwrap()
                .push(request.labels.map(|labels| {
                    labels
                        .iter()
                        .map(|l| l.to_ref().as_str().to_owned())
                        .collect()
                }));
            let spans = if request.wants_nothing() {
                Vec::new()
            } else {
                self.emits
                    .iter()
                    .map(|label| NerSpan::with_label(label.clone(), Confidence::MAX, 0..1))
                    .collect()
            };
            Ok(NerResponse::new(ModelId::new("recording"), spans))
        }
    }

    fn request<'a>(labels: Option<&'a [Label]>) -> NerRequest<'a> {
        NerRequest {
            text: "x",
            labels,
            language: None::<&LanguageTag>,
            correlation_id: None,
        }
    }

    fn catalog_labels() -> Vec<Label> {
        vec![
            (*builtins::EMAIL_ADDRESS).clone(),
            (*builtins::PERSON_NAME).clone(),
            (*builtins::ADDRESS).clone(),
        ]
    }

    fn person_and_address(inner: Recording) -> LabelScoped<Recording> {
        LabelScoped::new(
            inner,
            [builtins::PERSON_NAME.to_ref(), builtins::ADDRESS.to_ref()],
        )
    }

    #[tokio::test]
    async fn asks_only_for_supported_labels_in_requested_order() {
        let backend = person_and_address(Recording::default());
        let labels = catalog_labels();
        backend.call(request(Some(&labels))).await.unwrap();

        let asked = backend.inner().asked.lock().unwrap().clone();
        assert_eq!(
            asked,
            vec![Some(vec!["person_name".to_owned(), "address".to_owned()])]
        );
    }

    #[tokio::test]
    async fn drops_spans_outside_the_supported_set() {
        let inner = Recording {
            emits: vec![
                builtins::PERSON_NAME.to_ref(),
                builtins::EMAIL_ADDRESS.to_ref(),
            ],
            ..Recording::default()
        };
        let backend = person_and_address(inner);
        let labels = catalog_labels();
        let response = backend.call(request(Some(&labels))).await.unwrap();

        let found: Vec<_> = response.spans.iter().map(|s| s.label.clone()).collect();
        assert_eq!(found, vec![builtins::PERSON_NAME.to_ref()]);
    }

    #[tokio::test]
    async fn no_supported_label_asks_the_backend_for_none() {
        let backend = person_and_address(Recording::default());
        let labels = vec![(*builtins::EMAIL_ADDRESS).clone()];
        let response = backend.call(request(Some(&labels))).await.unwrap();

        assert!(response.spans.is_empty());
        assert_eq!(response.model.name, "recording");
        assert_eq!(
            backend.inner().asked.lock().unwrap().clone(),
            vec![Some(Vec::new())]
        );
    }

    #[tokio::test]
    async fn no_requested_labels_passes_through_filtered() {
        let inner = Recording {
            emits: vec![
                builtins::PERSON_NAME.to_ref(),
                builtins::EMAIL_ADDRESS.to_ref(),
            ],
            ..Recording::default()
        };
        let backend = person_and_address(inner);
        let response = backend.call(request(None)).await.unwrap();

        assert_eq!(backend.inner().asked.lock().unwrap().clone(), vec![None]);
        assert_eq!(response.spans.len(), 1);
    }

    #[tokio::test]
    async fn a_batch_asks_for_none_where_no_label_is_supported() {
        let inner = Recording {
            emits: vec![builtins::PERSON_NAME.to_ref()],
            ..Recording::default()
        };
        let backend = person_and_address(inner);
        let all = catalog_labels();
        let email_only = vec![(*builtins::EMAIL_ADDRESS).clone()];

        let responses = backend
            .call_batch(vec![
                request(Some(&all)),
                request(Some(&email_only)),
                request(Some(&all)),
            ])
            .await
            .unwrap();

        let counts: Vec<usize> = responses.iter().map(|r| r.spans.len()).collect();
        assert_eq!(counts, vec![1, 0, 1]);
        let asked: Vec<usize> = backend
            .inner()
            .asked
            .lock()
            .unwrap()
            .iter()
            .map(|labels| labels.as_ref().map_or(0, Vec::len))
            .collect();
        assert_eq!(asked, vec![2, 0, 2]);
    }
}
