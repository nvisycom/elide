//! The [`Enricher`] contract: context computed before recognizers run.

use std::sync::Arc;

use futures::future::{self, BoxFuture};

use crate::Component;
use crate::error::Result;
use crate::modality::Modality;
use crate::recognition::{Context, Subject};

/// Computes context for a [`Subject`] before the recognizers run over it.
///
/// An enricher produces no entities. It fills in per-call context that
/// recognizers consume: detecting the payload's language and asserting it
/// onto the context, stamping shared NLP artifacts (tokens, lemmas) keyed
/// by type, and so on. It is the *producer* side of the context;
/// recognizers are the consumers.
///
/// Enrichers run *sequentially*, before the (concurrent) recognition pass,
/// because a later enricher (or a recognizer) may depend on what an
/// earlier one wrote. An analyzer runs its enrichers in order, then hands
/// the payload and enriched context to its recognizers.
pub trait Enricher<M>: Component + Send + Sync
where
    M: Modality,
{
    /// Inspect the [`Subject`] and enrich it in place: an enricher writes its
    /// context (asserted languages, a produced artifact, shared NLP tokens) onto
    /// the subject and produces no return value. The analysis-wide
    /// [`Context`] is read-only (a detector may consult the caller's
    /// asserted languages or correlation id).
    ///
    /// # Errors
    ///
    /// Returns an error when enrichment fails (e.g. a detection backend is
    /// unreachable). A failed enricher aborts the call before recognition.
    ///
    /// [`Subject`]: crate::recognition::Subject
    /// [`Context`]: crate::recognition::Context
    fn enrich(
        &self,
        subject: &mut Subject<M>,
        ctx: &Context<'_>,
    ) -> impl Future<Output = Result<()>> + Send;

    /// Enrich a batch of `subjects` in place, under one shared context. The batch
    /// is a slice of what [`enrich`] takes.
    ///
    /// The default runs [`enrich`] for every subject concurrently.
    /// An enricher
    /// backed by a provider that accepts several inputs in one round-trip (OCR,
    /// speech-to-text) overrides this to build one request per subject and issue a
    /// single [`Backend::call_batch`], turning
    /// N provider round-trips into one. It stays behavior-preserving: each subject
    /// ends enriched exactly as a sequence of [`enrich`] calls would
    /// leave it, and an already-enriched subject is skipped.
    ///
    /// # Errors
    ///
    /// The first enrichment error; a batched enricher surfaces a whole-batch
    /// failure the same way, aborting the call before recognition.
    ///
    /// [`enrich`]: Self::enrich
    /// [`Backend::call_batch`]: crate::backend::Backend::call_batch
    fn enrich_batch(
        &self,
        subjects: &mut [&mut Subject<M>],
        ctx: &Context<'_>,
    ) -> impl Future<Output = Result<()>> + Send {
        async move {
            future::try_join_all(subjects.iter_mut().map(|subject| self.enrich(subject, ctx)))
                .await?;
            Ok(())
        }
    }
}

/// An [`Enricher`] as a trait object, for choosing an enricher at run time.
///
/// `Enricher`'s methods return `impl Future`, so it cannot be a trait object
/// itself; this companion returns boxed futures instead. Every enricher is one,
/// and a `Box<dyn DynEnricher<M>>` or `Arc<dyn DynEnricher<M>>` is an
/// [`Enricher`] again.
pub trait DynEnricher<M: Modality>: Component + Send + Sync {
    /// [`Enricher::enrich`], boxed.
    fn dyn_enrich<'a>(
        &'a self,
        subject: &'a mut Subject<M>,
        ctx: &'a Context<'_>,
    ) -> BoxFuture<'a, Result<()>>;

    /// [`Enricher::enrich_batch`], boxed.
    fn dyn_enrich_batch<'a>(
        &'a self,
        subjects: &'a mut [&mut Subject<M>],
        ctx: &'a Context<'_>,
    ) -> BoxFuture<'a, Result<()>>;
}

impl<M: Modality, E: Enricher<M>> DynEnricher<M> for E {
    fn dyn_enrich<'a>(
        &'a self,
        subject: &'a mut Subject<M>,
        ctx: &'a Context<'_>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(Enricher::enrich(self, subject, ctx))
    }

    fn dyn_enrich_batch<'a>(
        &'a self,
        subjects: &'a mut [&mut Subject<M>],
        ctx: &'a Context<'_>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(Enricher::enrich_batch(self, subjects, ctx))
    }
}

/// A boxed or shared [`DynEnricher`] is an [`Enricher`].
macro_rules! dyn_enricher {
    ($($handle:ident),*) => {$(
        impl<M: Modality> Enricher<M> for $handle<dyn DynEnricher<M>> {
            fn enrich(
                &self,
                subject: &mut Subject<M>,
                ctx: &Context<'_>,
            ) -> impl Future<Output = Result<()>> + Send {
                async move { DynEnricher::dyn_enrich(&**self, subject, ctx).await }
            }

            fn enrich_batch(
                &self,
                subjects: &mut [&mut Subject<M>],
                ctx: &Context<'_>,
            ) -> impl Future<Output = Result<()>> + Send {
                async move { DynEnricher::dyn_enrich_batch(&**self, subjects, ctx).await }
            }
        }
    )*};
}

dyn_enricher!(Box, Arc);
