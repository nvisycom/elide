//! [`TryOperator`] and [`WithFallback`]: declining operators and fallbacks.
//!
//! A [`TryOperator`] may decline a value, and a [`WithFallback`] wraps one to
//! run another operator when it does.
//!
//! Some operators only apply to values of a certain *shape*, [`Clamp`] reshapes
//! numbers, [`GeneralizeDate`] reshapes dates. When the value isn't that shape
//! (a non-numeric age, a free-text date), the operator hasn't *failed*; it
//! simply doesn't apply, and something else should decide what happens to that
//! value.
//!
//! A raw "try the next operator when this one errors" chain can't express this:
//! it can't tell "not applicable" (a routing decision) from a *hard* error, a
//! key fetch timed out, encryption failed, that must abort the redaction rather
//! than be silently swallowed into a weaker treatment. So the two are kept
//! distinct:
//!
//! - [`TryOperator`] refines [`Operator`] with [`try_anonymize`], which returns
//!   [`Attempt::Declined`] for "not applicable", separate from `Err`.
//! - [`WithFallback`] wraps a [`TryOperator`] and any [`Operator`], including a
//!   caller's own, running the fallback exactly when the primary declines. A
//!   genuine `Err` from either side still propagates.
//!
//! [`try_anonymize`]: TryOperator::try_anonymize
//! [`Clamp`]: super::Clamp
//! [`GeneralizeDate`]: super::GeneralizeDate

use elide_core::entity::Entity;
use elide_core::modality::Modality;
use elide_core::primitive::ComponentId;
use elide_core::redaction::{LeakProfile, Operator, Treatment};
use elide_core::{Component, Result};

/// What a [`TryOperator`] did with a value: applied, or declined it.
#[derive(Debug, Clone, PartialEq)]
pub enum Attempt<R> {
    /// The value was the operator's shape; this is its replacement.
    Applied(R),
    /// The value was not the operator's shape: a fallback decides.
    Declined,
}

/// An [`Operator`] that may decline to apply to a given value.
///
/// The refinement for operators like [`Clamp`] and [`GeneralizeDate`] that only
/// reshape values of a particular shape. [`try_anonymize`] returns
/// [`Attempt::Applied`] when it applied, [`Attempt::Declined`] when the value
/// wasn't its shape, a distinct, first-class outcome, and `Err` only for a
/// genuine failure.
///
/// It is a supertrait of [`Operator`]: a `TryOperator` *is* an operator. Its
/// [`Operator::anonymize`] is the "used on its own" behaviour (these operators
/// erase a declined value, the safe default); wrap it in [`WithFallback`] to
/// choose a different treatment for declined values.
///
/// [`try_anonymize`]: TryOperator::try_anonymize
/// [`Clamp`]: super::Clamp
/// [`GeneralizeDate`]: super::GeneralizeDate
pub trait TryOperator<M: Modality>: Operator<M> {
    /// Compute the replacement for `entity` and how much it leaks, or decline
    /// when this operator doesn't apply to `data`.
    ///
    /// [`Attempt::Declined`] means "not my shape", defer to a fallback. It is
    /// never used for a real failure; that is an `Err`, which aborts the batch.
    fn try_anonymize(
        &self,
        entity: &Entity<M>,
        data: &M::Data,
    ) -> impl Future<Output = Result<Attempt<Treatment<M>>>> + Send;
}

/// Runs a [`TryOperator`], falling back to another [`Operator`] if it declines.
///
/// Runs `primary` first. When it produces a replacement, that is the result.
/// When it *declines* (`try_anonymize` returns [`Attempt::Declined`], the value
/// wasn't the primary's shape), `fallback` runs instead. The fallback is any
/// [`Operator`], so a caller composes their own treatment for the leftover
/// values:
///
/// ```
/// # use elide_redaction::operators::{Clamp, Remove, WithFallback};
/// // Ages: cap at 90, and erase anything that isn't a number.
/// let op = WithFallback::new(Clamp::new().with_ceiling(90.0, "90 or older"), Remove);
/// # let _ = op;
/// ```
///
/// A hard error from either operator still propagates, only the primary's "not
/// applicable" is caught here.
#[derive(Debug, Clone)]
pub struct WithFallback<P, F> {
    primary: P,
    fallback: F,
}

impl<P, F> WithFallback<P, F> {
    /// Run `primary`, deferring to `fallback` when it declines a value.
    pub fn new(primary: P, fallback: F) -> Self {
        Self { primary, fallback }
    }
}

impl<P: Component, F: Component> Component for WithFallback<P, F> {
    fn id(&self) -> ComponentId {
        // One composite identity naming both paths a value might take, e.g.
        // `generalize_date@1.0.0-or-else-remove@1.0.0`. The audit records this
        // whichever branch fired, so it never falsely claims a value was
        // erased when it was reshaped, nor the reverse.
        composite_id(&self.primary.id(), &self.fallback.id())
    }
}

impl<M, P, F> Operator<M> for WithFallback<P, F>
where
    M: Modality,
    P: TryOperator<M>,
    F: Operator<M>,
{
    fn leak_profile(&self) -> LeakProfile {
        // A value could take either path, so the profile a caller can
        // *rely on* is the leakier (smaller) of the two.
        self.primary
            .leak_profile()
            .min(self.fallback.leak_profile())
    }

    async fn anonymize(&self, entity: &Entity<M>, data: &M::Data) -> Result<Option<Treatment<M>>> {
        match self.primary.try_anonymize(entity, data).await? {
            Attempt::Applied(treatment) => Ok(Some(treatment)),
            Attempt::Declined => self.fallback.anonymize(entity, data).await,
        }
    }
}

/// Build the composite operator id for a [`WithFallback`], naming both the
/// primary and the fallback with their versions (e.g.
/// `generalize_date@1.0.0-or-else-remove@1.0.0`). Folding in each operand's
/// version keeps the audit trail exact: it records which build of *both* paths
/// a value could have taken, not just their names.
fn composite_id(primary: &ComponentId, fallback: &ComponentId) -> ComponentId {
    ComponentId::new(format!("{primary}-or-else-{fallback}"), "1.0.0")
}

#[cfg(test)]
mod tests {

    use elide_core::modality::text::{Text, TextData, TextReplacement};
    use elide_core::redaction::OperatorFixture;

    use super::*;
    use crate::operators::{Clamp, Keep, Remove, Truncate};

    #[tokio::test]
    async fn primary_result_is_used_when_it_applies() {
        let op = WithFallback::new(Clamp::new().with_ceiling(90.0, "90 or older"), Remove);
        let out = OperatorFixture::<Text>::replacement(
            &op,
            &Entity::fixture("age", 0..3),
            &TextData::new("94"),
        )
        .await;
        assert_eq!(out, Some(TextReplacement::replaced("90 or older")));
    }

    #[tokio::test]
    async fn fallback_runs_when_the_primary_declines() {
        // A non-number: Clamp declines, so the custom fallback (Keep) runs
        // instead of the safe default (erase), and leaves the value as it is.
        let op = WithFallback::new(Clamp::new().with_ceiling(90.0, "x"), Keep);
        let out = OperatorFixture::<Text>::replacement(
            &op,
            &Entity::fixture("age", 0..3),
            &TextData::new("N/A"),
        )
        .await;
        assert_eq!(out, None);
    }

    #[tokio::test]
    async fn composite_id_names_both_paths_with_versions() {
        let op = WithFallback::new(Clamp::new().with_ceiling(90.0, "x"), Remove);
        // Each operand contributes name@version, so the audit records which
        // build of both paths a value could have taken.
        assert_eq!(op.id().name, "clamp@1.0.0-or-else-remove@1.0.0");
    }

    #[tokio::test]
    async fn leak_profile_is_the_leakier_of_the_two() {
        // Truncate is Partial, Remove Irrecoverable: the pair reports Partial,
        // the guarantee a caller can rely on.
        let op = WithFallback::new(Truncate::suffix(4), Remove);
        assert_eq!(Operator::<Text>::leak_profile(&op), LeakProfile::Partial);
        // Keep is Exposed, so a pair with it is too.
        let op = WithFallback::new(Truncate::suffix(4), Keep);
        assert_eq!(Operator::<Text>::leak_profile(&op), LeakProfile::Exposed);
    }

    #[tokio::test]
    async fn the_side_that_ran_reports_its_profile() {
        let op = WithFallback::new(Clamp::new().with_ceiling(90.0, "x"), Keep);
        let clamped =
            Operator::<Text>::anonymize(&op, &Entity::fixture("age", 0..3), &TextData::new("94"))
                .await
                .unwrap()
                .expect("the clamp applies");
        assert_eq!(clamped.leak_profile, LeakProfile::Partial);

        let in_range =
            Operator::<Text>::anonymize(&op, &Entity::fixture("age", 0..3), &TextData::new("73"))
                .await
                .unwrap()
                .expect("the clamp passes it through");
        assert_eq!(in_range.leak_profile, LeakProfile::Exposed);

        let declined = WithFallback::new(Clamp::new().with_ceiling(90.0, "x"), Remove);
        let removed = Operator::<Text>::anonymize(
            &declined,
            &Entity::fixture("age", 0..3),
            &TextData::new("N/A"),
        )
        .await
        .unwrap()
        .expect("the fallback removes it");
        assert_eq!(removed.leak_profile, LeakProfile::Irrecoverable);
    }
}
