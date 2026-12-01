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
#[async_trait::async_trait]
pub trait Operator<M: Modality>: Component + Send + Sync {
    /// How much this operator's output leaks about the original it replaces,
    /// for policy authoring and audit reporting.
    fn leak_profile(&self) -> LeakProfile;

    /// What to write for `entity`, reading its underlying `data`, and how
    /// much it leaks, or `None` to leave it as it is, so nothing is written
    /// for it. Pure: produces the instruction, does not apply it.
    ///
    /// An operator that applies one treatment reports its
    /// [`leak_profile`](Self::leak_profile), with [`Treatment::declared`]. One
    /// that chooses per value (one with a fallback) reports the treatment it
    /// chose, which can leak less than it declares.
    async fn anonymize(&self, entity: &Entity<M>, data: &M::Data) -> Result<Option<Treatment<M>>>;
}

/// What an [`Operator`] writes, for a test: the replacement alone.
#[cfg(feature = "fixtures")]
#[cfg_attr(docsrs, doc(cfg(feature = "fixtures")))]
#[async_trait::async_trait]
pub trait OperatorFixture<M: Modality>: Operator<M> {
    /// The replacement [`anonymize`](Operator::anonymize) gives `entity` over
    /// `data`, or `None` when it leaves it as it is.
    ///
    /// # Panics
    ///
    /// When the operator fails.
    async fn replacement(&self, entity: &Entity<M>, data: &M::Data) -> Option<M::Replacement> {
        self.anonymize(entity, data)
            .await
            .expect("the operator runs")
            .map(|treatment| treatment.replacement)
    }
}

#[cfg(feature = "fixtures")]
impl<M: Modality, O: Operator<M> + ?Sized> OperatorFixture<M> for O {}

#[async_trait::async_trait]
impl<M, T> Operator<M> for Box<T>
where
    M: Modality,
    T: Operator<M> + ?Sized,
{
    fn leak_profile(&self) -> LeakProfile {
        (**self).leak_profile()
    }

    async fn anonymize(&self, entity: &Entity<M>, data: &M::Data) -> Result<Option<Treatment<M>>> {
        (**self).anonymize(entity, data).await
    }
}

#[async_trait::async_trait]
impl<M, T> Operator<M> for Arc<T>
where
    M: Modality,
    T: Operator<M> + ?Sized,
{
    fn leak_profile(&self) -> LeakProfile {
        (**self).leak_profile()
    }

    async fn anonymize(&self, entity: &Entity<M>, data: &M::Data) -> Result<Option<Treatment<M>>> {
        (**self).anonymize(entity, data).await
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
#[async_trait::async_trait]
pub trait ReversibleOperator<M: Modality>: Operator<M> {
    /// Recover the original data for `entity` from its `replacement`, or
    /// `None` if it cannot be reversed.
    async fn deanonymize(
        &self,
        entity: &Entity<M>,
        replacement: &M::Replacement,
    ) -> Result<Option<M::Data>>;
}

#[async_trait::async_trait]
impl<M, T> ReversibleOperator<M> for Box<T>
where
    M: Modality,
    T: ReversibleOperator<M> + ?Sized,
{
    async fn deanonymize(
        &self,
        entity: &Entity<M>,
        replacement: &M::Replacement,
    ) -> Result<Option<M::Data>> {
        (**self).deanonymize(entity, replacement).await
    }
}

#[async_trait::async_trait]
impl<M, T> ReversibleOperator<M> for Arc<T>
where
    M: Modality,
    T: ReversibleOperator<M> + ?Sized,
{
    async fn deanonymize(
        &self,
        entity: &Entity<M>,
        replacement: &M::Replacement,
    ) -> Result<Option<M::Data>> {
        (**self).deanonymize(entity, replacement).await
    }
}
