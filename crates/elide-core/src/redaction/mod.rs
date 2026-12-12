//! Operator contracts: how a detected entity is replaced, masked, or removed.
//!
//! An operator reads an [`Entity`] and the [`Data`] under it and
//! *computes* a [`Replacement`] (mask, replace, hash, encrypt, blur, …)
//! without mutating anything; applying the replacement back into the
//! document is the codec's job. The forward direction is [`Operator`];
//! the optional reverse is [`ReversibleOperator`]. Every operator is an
//! [`Operator`]; only reversible ones (encrypt → decrypt) additionally
//! implement [`ReversibleOperator`].
//!
//! This module defines the operator contracts and the [`Redactions`]
//! batch they feed into. The redaction engine, the concrete operators,
//! the token vault they resolve through, and the label→operator registry
//! that selects them, lives in `elide-redaction`.
//!
//! [`Entity`]: crate::entity::Entity
//! [`Data`]: crate::modality::Modality::Data
//! [`Replacement`]: crate::modality::Modality::Replacement

mod attribution;
mod generator;
mod hidden_content;
mod leak_profile;
mod redactions;
mod treatment;

use std::sync::Arc;

use futures::future::BoxFuture;

pub(crate) use self::attribution::hash_opt;
pub use self::attribution::{Attribution, CitedAttribution, FreeformAttribution};
pub use self::generator::Generator;
pub use self::hidden_content::{
    Disposition, HiddenContent, HiddenContentKind, HiddenContentPolicy,
};
pub use self::leak_profile::LeakProfile;
pub use self::redactions::Redactions;
pub use self::treatment::Treatment;
use crate::Component;
use crate::entity::Entity;
use crate::error::Result;
use crate::modality::Modality;

/// A redaction operator: computes what replaces an entity to hide it.
///
/// Modelled on Presidio's anonymizer operators (replace, redact, mask,
/// hash, encrypt, keep, custom), generalised to be multimodal. Every
/// redaction operator implements this trait.
///
/// An operator is **pure**: it reads the entity and the [`Data`] under
/// it and returns a [`Replacement`] (the instruction for what to write), or
/// `None` to leave the entity as it is, *without* mutating anything. Applying the replacement back into the
/// document is the codec's job. This keeps operators free of format
/// knowledge (a mask works the same whether the text lives in a PDF or a
/// CSV), trivially testable, and cacheable. A reversible operator
/// (encrypt) additionally implements [`ReversibleOperator`]; an
/// irreversible one (mask, redact, hash) does not.
///
/// Generic over the [`Modality`] `M`: reads `M::Data`, returns an
/// `M::Replacement`.
///
/// [`Data`]: Modality::Data
/// [`Replacement`]: Modality::Replacement
pub trait Operator<M: Modality>: Component + Send + Sync {
    /// How much this operator's output leaks about the original it replaces,
    /// for policy authoring and audit reporting.
    fn leak_profile(&self) -> LeakProfile;

    /// What to write for `entity`, reading its underlying `data`, and how
    /// much it leaks, or `None` to leave it as it is, so nothing is written
    /// for it. Pure: produces the instruction, does not apply it.
    ///
    /// An operator that applies one treatment reports its
    /// [`leak_profile`], with [`Treatment::declared`]. One
    /// that chooses per value (one with a fallback) reports the treatment it
    /// chose, which can leak less than it declares.
    ///
    /// [`leak_profile`]: Self::leak_profile
    fn anonymize(
        &self,
        entity: &Entity<M>,
        data: &M::Data,
    ) -> impl Future<Output = Result<Option<Treatment<M>>>> + Send;
}

/// What an [`Operator`] writes, for a test: the replacement alone.
#[cfg(feature = "fixtures")]
#[cfg_attr(docsrs, doc(cfg(feature = "fixtures")))]
pub trait OperatorFixture<M: Modality>: Operator<M> {
    /// The replacement [`anonymize`] gives `entity` over
    /// `data`, or `None` when it leaves it as it is.
    ///
    /// # Panics
    ///
    /// When the operator fails.
    ///
    /// [`anonymize`]: Operator::anonymize
    fn replacement(
        &self,
        entity: &Entity<M>,
        data: &M::Data,
    ) -> impl Future<Output = Option<M::Replacement>> + Send {
        async move {
            self.anonymize(entity, data)
                .await
                .expect("the operator runs")
                .map(|treatment| treatment.replacement)
        }
    }
}

#[cfg(feature = "fixtures")]
impl<M: Modality, O: Operator<M>> OperatorFixture<M> for O {}

impl<M, T> Operator<M> for Arc<T>
where
    M: Modality,
    T: Operator<M>,
{
    fn leak_profile(&self) -> LeakProfile {
        (**self).leak_profile()
    }

    fn anonymize(
        &self,
        entity: &Entity<M>,
        data: &M::Data,
    ) -> impl Future<Output = Result<Option<Treatment<M>>>> + Send {
        (**self).anonymize(entity, data)
    }
}

/// Reversible redaction operator: recovers the original data it replaced.
///
/// A supertrait extension of [`Operator`]: a `ReversibleOperator` is
/// always also an [`Operator`], sharing the same [`id`], and only
/// reversible operators (encrypt → decrypt) implement it. Like
/// `anonymize`, it is **pure**: it reads the entity and the
/// [`Replacement`] and returns the recovered [`Data`], without mutating
/// anything.
///
/// Recovery material may live inside the replacement itself
/// (self-contained, e.g. an AES-GCM ciphertext blob) or be looked up
/// out-of-band keyed by the entity. Returns `None` when this operator
/// cannot recover the original for the given replacement (e.g. the
/// replacement wasn't produced by it).
///
/// [`id`]: Component::id
/// [`Replacement`]: Modality::Replacement
/// [`Data`]: Modality::Data
pub trait ReversibleOperator<M: Modality>: Operator<M> {
    /// Recover the original data for `entity` from its `replacement`, or
    /// `None` if it cannot be reversed.
    fn deanonymize(
        &self,
        entity: &Entity<M>,
        replacement: &M::Replacement,
    ) -> impl Future<Output = Result<Option<M::Data>>> + Send;
}

impl<M, T> ReversibleOperator<M> for Arc<T>
where
    M: Modality,
    T: ReversibleOperator<M>,
{
    fn deanonymize(
        &self,
        entity: &Entity<M>,
        replacement: &M::Replacement,
    ) -> impl Future<Output = Result<Option<M::Data>>> + Send {
        (**self).deanonymize(entity, replacement)
    }
}

/// An [`Operator`] as a trait object, for choosing an operator at run time.
///
/// `Operator::anonymize` returns `impl Future`, so it cannot be a trait object
/// itself; this companion returns a boxed future instead. Every operator is
/// one, and a `Box<dyn DynOperator<M>>` or `Arc<dyn DynOperator<M>>` is an
/// [`Operator`] again, so an operator picked from configuration attaches to a
/// rule like any other.
pub trait DynOperator<M: Modality>: Component + Send + Sync {
    /// [`Operator::leak_profile`].
    fn dyn_leak_profile(&self) -> LeakProfile;

    /// [`Operator::anonymize`], boxed.
    fn dyn_anonymize<'a>(
        &'a self,
        entity: &'a Entity<M>,
        data: &'a M::Data,
    ) -> BoxFuture<'a, Result<Option<Treatment<M>>>>;
}

impl<M: Modality, O: Operator<M>> DynOperator<M> for O {
    fn dyn_leak_profile(&self) -> LeakProfile {
        Operator::leak_profile(self)
    }

    fn dyn_anonymize<'a>(
        &'a self,
        entity: &'a Entity<M>,
        data: &'a M::Data,
    ) -> BoxFuture<'a, Result<Option<Treatment<M>>>> {
        Box::pin(Operator::anonymize(self, entity, data))
    }
}

/// A [`ReversibleOperator`] as a trait object, for choosing one at run time.
///
/// Every reversible operator is one, and a `Box<dyn DynReversibleOperator<M>>`
/// or `Arc<dyn DynReversibleOperator<M>>` is a [`ReversibleOperator`] again.
pub trait DynReversibleOperator<M: Modality>: DynOperator<M> {
    /// [`ReversibleOperator::deanonymize`], boxed.
    fn dyn_deanonymize<'a>(
        &'a self,
        entity: &'a Entity<M>,
        replacement: &'a M::Replacement,
    ) -> BoxFuture<'a, Result<Option<M::Data>>>;
}

impl<M: Modality, O: ReversibleOperator<M>> DynReversibleOperator<M> for O {
    fn dyn_deanonymize<'a>(
        &'a self,
        entity: &'a Entity<M>,
        replacement: &'a M::Replacement,
    ) -> BoxFuture<'a, Result<Option<M::Data>>> {
        Box::pin(ReversibleOperator::deanonymize(self, entity, replacement))
    }
}

/// A boxed or shared [`DynOperator`] or [`DynReversibleOperator`] is an
/// [`Operator`], and the latter a [`ReversibleOperator`].
macro_rules! dyn_operator {
    ($($handle:ident),*) => {$(
        impl<M: Modality> Operator<M> for $handle<dyn DynOperator<M>> {
            fn leak_profile(&self) -> LeakProfile {
                DynOperator::dyn_leak_profile(&**self)
            }

            fn anonymize(
                &self,
                entity: &Entity<M>,
                data: &M::Data,
            ) -> impl Future<Output = Result<Option<Treatment<M>>>> + Send {
                async move { DynOperator::dyn_anonymize(&**self, entity, data).await }
            }
        }

        impl<M: Modality> Operator<M> for $handle<dyn DynReversibleOperator<M>> {
            fn leak_profile(&self) -> LeakProfile {
                DynOperator::dyn_leak_profile(&**self)
            }

            fn anonymize(
                &self,
                entity: &Entity<M>,
                data: &M::Data,
            ) -> impl Future<Output = Result<Option<Treatment<M>>>> + Send {
                async move { DynOperator::dyn_anonymize(&**self, entity, data).await }
            }
        }

        impl<M: Modality> ReversibleOperator<M> for $handle<dyn DynReversibleOperator<M>> {
            fn deanonymize(
                &self,
                entity: &Entity<M>,
                replacement: &M::Replacement,
            ) -> impl Future<Output = Result<Option<M::Data>>> + Send {
                async move { DynReversibleOperator::dyn_deanonymize(&**self, entity, replacement).await }
            }
        }
    )*};
}

dyn_operator!(Box, Arc);
