//! [`Pseudonymize`]: replace an entity with a consistent synthetic value,
//! backed by a vault so every mention of one entity reads the same.

use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::text::TextReplacement;
use elide_core::modality::{Modality, TextRedactable};
use elide_core::redaction::{Generator, LeakProfile, Operator};
use elide_core::{Component, Error, Result};

use crate::vault::Vault;

/// Replace an entity with a consistent generated surrogate.
///
/// The pseudonymizing operator: where [`Replace`] writes a fixed marker
/// and [`Sha2Hash`] a digest, [`Pseudonymize`] substitutes a per-entity
/// surrogate from a [`Generator`] and, crucially, replays the *same*
/// surrogate every time that entity recurs. That consistency is what
/// preserves a document's referential structure: "Alice told Bob, then
/// Alice left" keeps two distinct, stable stand-ins for Alice and Bob
/// rather than collapsing or scattering them. The default [`RandomToken`]
/// generator mints opaque tokens; swap in one that produces believable
/// names when readability matters.
///
/// # How consistency is keyed
///
/// Each entity reduces to a key of `(label, seed)`, where the seed is the
/// entity's [coreference] id when it has one, else its original value.
/// Coreference is the stronger signal: it ties `Alice`, `she`, and
/// `Ms. Smith` to one cluster, so all three draw the same surrogate even
/// though their surface text differs. Absent coreference, equal values
/// still collapse to one surrogate.
///
/// The key resolves through the vault with [`get_or_try_insert_with`], so
/// the first mention generates and stores the surrogate and every later
/// mention reads it back, atomically, even if mentions are pseudonymized
/// concurrently. Folding the `label` into the key lets one vault back
/// several `Pseudonymize` operators without their surrogates colliding.
///
/// # Recoverability
///
/// [`LeakProfile::Recoverable`]: the vault keeps the mapping that produced
/// each surrogate, keyed by the original value or, for a coreferent entity,
/// its cluster id; without it the surrogate is just an opaque token. A
/// value-keyed entry links its surrogate to the value it replaced directly. A
/// cluster-keyed entry stores no original text, so linking its surrogate back
/// also needs the entities (with their coreference clusters) from the
/// detection call. This is a link, not a decryption: the operator is not
/// reversible.
///
/// [`Vault`]: crate::vault::Vault
/// [`Generator`]: elide_core::redaction::Generator
/// [`RandomToken`]: crate::generator::RandomToken
/// [`get_or_try_insert_with`]: crate::vault::Vault::get_or_try_insert_with
/// [coreference]: elide_core::entity::EntityCoRef
/// [`Replace`]: crate::operators::Replace
/// [`Sha2Hash`]: crate::operators::Sha2Hash
#[derive(Debug, Clone, Component)]
#[component(name = "pseudonymize", version = "1.0.0")]
pub struct Pseudonymize<V, G> {
    vault: V,
    generator: G,
}

impl<V, G> Pseudonymize<V, G> {
    /// A pseudonymizer that mints surrogates with `generator` and keeps
    /// them consistent in `vault`.
    pub fn new(vault: V, generator: G) -> Self {
        Self { vault, generator }
    }
}

/// The vault key a [`Pseudonymize`] operator looks surrogates up under.
///
/// An entity's label paired with its cluster seed (coreference id when present,
/// else the original value).
///
/// Folding the label into the key lets one vault back several `Pseudonymize`
/// operators without their surrogates colliding across labels. It is named in
/// the operator's [`Vault`] bound, `V: Vault<PseudonymizeKey, TextReplacement>`,
/// so a caller wiring a custom vault for `Pseudonymize` can spell that bound.
///
/// [`Vault`]: crate::vault::Vault
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PseudonymizeKey {
    /// The entity's label, the class the surrogate belongs to.
    pub label: LabelRef,
    /// The cluster seed. Equal seeds under the same label share one surrogate.
    pub seed: PseudonymizeSeed,
}

/// What a [`PseudonymizeKey`] groups mentions by: a cluster, or the value.
///
/// A coreference cluster, or the value itself when the entity has none.
///
/// The two never collide: a cluster named `alice` and a value `alice` are
/// different seeds, so an unrelated mention of the text cannot take a
/// cluster's surrogate.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PseudonymizeSeed {
    /// The entity's coreference cluster id.
    CoRef(String),
    /// The entity's original value, for an entity with no cluster.
    Value(String),
}

impl PseudonymizeSeed {
    /// The seed of `entity`, whose original value is `value`.
    fn of<M: Modality>(entity: &Entity<M>, value: &str) -> Self {
        match entity.coref() {
            Some(coref) => Self::CoRef(coref.as_str().to_owned()),
            None => Self::Value(value.to_owned()),
        }
    }
}

#[async_trait::async_trait]
impl<M, V, G> Operator<M> for Pseudonymize<V, G>
where
    M: TextRedactable,
    V: Vault<PseudonymizeKey, TextReplacement>,
    G: Generator<M>,
{
    fn leak_profile(&self) -> LeakProfile {
        // The surrogate-to-original mapping is recoverable to whoever
        // holds the vault.
        LeakProfile::Recoverable
    }

    async fn anonymize(
        &self,
        entity: &Entity<M>,
        data: &M::Data,
    ) -> Result<Option<M::Replacement>> {
        let key = PseudonymizeKey {
            label: entity.label().clone(),
            seed: PseudonymizeSeed::of(entity, data.as_ref()),
        };
        // The vault stores the text surrogate, so one vault serves every
        // modality; a generator must produce a text treatment.
        let surrogate = self
            .vault
            .get_or_try_insert_with(key, || {
                self.generator
                    .generate(entity, data)
                    .try_into()
                    .map_err(|_| {
                        Error::redaction("pseudonymize generator must produce a text surrogate")
                    })
            })
            .await?;
        Ok(Some(M::Replacement::from(surrogate)))
    }
}

#[cfg(test)]
mod tests {
    use elide_core::entity::audit::{Pattern, PatternRule};
    use elide_core::entity::{Birth, EntityCoRef, LabelRef};
    use elide_core::modality::text::{Text, TextData, TextLocation};
    use elide_core::primitive::{ComponentId, Confidence};

    use super::*;
    use crate::generator::RandomToken;
    use crate::vault::InMemoryVault;

    fn entity(label: &str, coref: Option<&str>) -> Entity<Text> {
        let location = TextLocation::inline(0..1);
        let entity = Entity::new(Birth::new(
            Confidence::MAX,
            Pattern::new(
                ComponentId::new("t", "1"),
                LabelRef::new(label),
                location,
                PatternRule::default(),
            ),
        ));
        match coref {
            Some(c) => entity.with_coref(EntityCoRef::new(c.to_owned())),
            None => entity,
        }
    }

    #[tokio::test]
    async fn coreferent_mentions_share_one_surrogate() {
        let op = Pseudonymize::new(InMemoryVault::new(), RandomToken);
        // "Alice" and "she" are one cluster; their surface text differs.
        let alice = entity("PERSON", Some("c1"));
        let she = entity("PERSON", Some("c1"));

        let a = op.anonymize(&alice, &TextData::new("Alice")).await.unwrap();
        let b = op.anonymize(&she, &TextData::new("she")).await.unwrap();

        assert_eq!(a, b); // same cluster -> same surrogate
    }

    /// A cluster id and a raw value that read the same are different seeds.
    #[tokio::test]
    async fn a_cluster_id_and_an_equal_value_do_not_collide() {
        let op = Pseudonymize::new(InMemoryVault::new(), RandomToken);
        let clustered = entity("PERSON", Some("alice"));
        let unclustered = entity("PERSON", None);

        let a = op
            .anonymize(&clustered, &TextData::new("Alice"))
            .await
            .unwrap();
        let b = op
            .anonymize(&unclustered, &TextData::new("alice"))
            .await
            .unwrap();

        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn distinct_clusters_get_distinct_surrogates() {
        let op = Pseudonymize::new(InMemoryVault::new(), RandomToken);
        let alice = entity("PERSON", Some("c1"));
        let bob = entity("PERSON", Some("c2"));

        let a = op.anonymize(&alice, &TextData::new("Alice")).await.unwrap();
        let b = op.anonymize(&bob, &TextData::new("Bob")).await.unwrap();

        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn cloned_operator_shares_the_vault() {
        // Cloning the operator clones the vault's Arc, so both halves draw
        // from one map: the same cluster reads one surrogate across them.
        let op = Pseudonymize::new(InMemoryVault::new(), RandomToken);
        let clone = op.clone();
        let entity = entity("PERSON", Some("c1"));

        let a = op
            .anonymize(&entity, &TextData::new("Alice"))
            .await
            .unwrap();
        let b = clone
            .anonymize(&entity, &TextData::new("Alice"))
            .await
            .unwrap();

        assert_eq!(a, b);
    }

    #[tokio::test]
    async fn without_coref_equal_values_share_a_surrogate() {
        let op = Pseudonymize::new(InMemoryVault::new(), RandomToken);
        let first = entity("PERSON", None);
        let second = entity("PERSON", None);

        let a = op.anonymize(&first, &TextData::new("Alice")).await.unwrap();
        let b = op
            .anonymize(&second, &TextData::new("Alice"))
            .await
            .unwrap();

        assert_eq!(a, b); // same value -> same surrogate
    }
}
