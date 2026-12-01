//! The [`Deanonymizer`], the "recover" engine.
//!
//! The reverse of [`Anonymizer`]: per entity it resolves a
//! [`ReversibleOperator`] (e.g. `AesEncrypt`), reads the replacement text the
//! document holds, recovers the original, and writes it back. Supported for
//! modalities whose data and recoverable replacement are both text ([`Text`]
//! and [`Tabular`]), where the stored value can be lifted back to a
//! [`TextReplacement`] for the operator to reverse.
//!
//! [`Anonymizer`]: crate::Anonymizer
//! [`ReversibleOperator`]: elide_core::redaction::ReversibleOperator
//! [`Text`]: elide_core::modality::text::Text
//! [`Tabular`]: elide_core::modality::tabular::Tabular
//! [`TextReplacement`]: elide_core::modality::text::TextReplacement

mod registry;

use elide_core::Result;
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::text::{TextData, TextReplacement};
use elide_core::modality::{DataReader, DataWriter, Modality};
use elide_core::redaction::{Redactions, ReversibleOperator};

use self::registry::ReversibleRegistry;

/// The recovery engine: restores entities' originals through reversible
/// operators.
///
/// It picks a reversible operator per entity.
///
/// Selection is an ordered list of rules tried top to bottom, first match
/// winning: bind an operator to a label with [`with_label`], or as a
/// catch-all with [`with_fallback`]. [`deanonymize`] resolves and runs the
/// operators, writing the recovered originals back into the target.
///
/// Pairs with [`Anonymizer`]: encrypt under a label on the way in, decrypt
/// under the same label on the way out.
///
/// [`with_label`]: Deanonymizer::with_label
/// [`with_fallback`]: Deanonymizer::with_fallback
/// [`deanonymize`]: Deanonymizer::deanonymize
/// [`Anonymizer`]: crate::Anonymizer
pub struct Deanonymizer<M: Modality> {
    operators: ReversibleRegistry<M>,
}

impl<M: Modality> Deanonymizer<M> {
    /// A deanonymizer with no rules.
    pub fn new() -> Self {
        Self {
            operators: ReversibleRegistry::new(),
        }
    }

    /// Append a rule binding `operator` to an exact label.
    #[must_use]
    pub fn with_label<O: ReversibleOperator<M> + 'static>(
        mut self,
        label: LabelRef,
        operator: O,
    ) -> Self {
        self.operators.push_label(label, operator);
        self
    }

    /// Append a catch-all rule: `operator` runs for every entity not yet
    /// matched.
    #[must_use]
    pub fn with_fallback<O: ReversibleOperator<M> + 'static>(mut self, operator: O) -> Self {
        self.operators.push_fallback(operator);
        self
    }
}

/// Recovery for a modality whose value is plain text ([`Text`] and
/// [`Tabular`]): the stored replacement is text, so it lifts back to the
/// modality's replacement for the operator to reverse.
///
/// [`Text`]: elide_core::modality::text::Text
/// [`Tabular`]: elide_core::modality::tabular::Tabular
impl<M> Deanonymizer<M>
where
    M: Modality<Data = TextData>,
    M::Replacement: From<TextReplacement>,
{
    /// Plan the recovery of every entity, reading values from `reader`,
    /// applying none.
    ///
    /// Each entity's current value is read from `reader`; nothing is written.
    ///
    /// For each entity: resolve its reversible operator, read the current
    /// (replaced) value, lift it back to the modality's replacement, and
    /// recover the original. Entities with no operator, or an unrecoverable
    /// value (wrong key, not produced by this operator), are skipped.
    ///
    /// # Errors
    ///
    /// An entity whose location `reader` cannot read, or an operator's error.
    pub async fn plan(
        &self,
        entities: &[Entity<M>],
        reader: &impl DataReader<M>,
    ) -> Result<Redactions<M>> {
        let mut redactions = Redactions::new();
        for entity in entities {
            let Some(operator) = self.operators.resolve(entity) else {
                continue;
            };
            let data = reader.read_at(entity.location()).await?;
            // The document holds the replacement text as data; lift it back
            // to the modality's replacement so the operator can reverse it.
            let current = M::Replacement::from(TextReplacement::replaced(data.as_str()));
            let Some(original) = operator.dyn_deanonymize(entity, &current).await? else {
                tracing::debug!(
                    modality = M::NAME,
                    label = entity.label().as_str(),
                    "value not recoverable; skipping",
                );
                continue;
            };
            redactions.push(
                entity.location().clone(),
                M::Replacement::from(TextReplacement::replaced(original.as_str())),
            );
        }
        Ok(redactions)
    }

    /// Recover every entity, writing its original value back into `target`.
    ///
    /// The value is the one its operator recovers.
    ///
    /// The complete recovery step: [`plan`]s each entity's original (reading
    /// its current value from `target`), then hands the batch to
    /// [`DataWriter::write_at`]. `target` is both reader and writer.
    ///
    /// [`plan`]: Self::plan
    pub async fn deanonymize<T>(&self, target: &mut T, entities: &[Entity<M>]) -> Result<()>
    where
        T: DataReader<M> + DataWriter<M>,
    {
        let redactions = self.plan(entities, target).await?;
        target.write_at(redactions).await
    }
}

impl<M: Modality> Default for Deanonymizer<M> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(test, feature = "aes"))]
mod tests {
    use std::sync::Arc;

    use elide_core::entity::LabelRef;
    use elide_core::modality::text::Text;
    use elide_core::redaction::DynReversibleOperator;

    use crate::Deanonymizer;
    use crate::operators::AesEncrypt;

    /// One reversible operator shared behind an [`Arc`] serves several rules:
    /// `ReversibleOperator` is implemented for `Arc<O>`. That this compiles is
    /// the assertion.
    #[test]
    fn a_shared_reversible_operator_satisfies_the_builder() {
        let aes = Arc::new(AesEncrypt::with_key([0u8; 32].to_vec()));

        let _ = Deanonymizer::<Text>::new()
            .with_label(LabelRef::new("EMAIL_ADDRESS"), Arc::clone(&aes))
            .with_fallback(aes);
    }

    /// Reversible operators chosen at run time attach as trait objects: a
    /// `Box<dyn DynReversibleOperator>` and an `Arc<dyn DynReversibleOperator>`
    /// are each a `ReversibleOperator`. That this compiles is the assertion.
    #[test]
    fn reversible_operators_chosen_at_run_time_satisfy_the_builder() {
        let boxed: Box<dyn DynReversibleOperator<Text>> =
            Box::new(AesEncrypt::with_key([0u8; 32].to_vec()));
        let arced: Arc<dyn DynReversibleOperator<Text>> =
            Arc::new(AesEncrypt::with_key([1u8; 32].to_vec()));

        let _ = Deanonymizer::<Text>::new()
            .with_label(LabelRef::new("EMAIL_ADDRESS"), boxed)
            .with_fallback(arced);
    }
}
