//! [`Treatment`]: what an operator writes for an entity, and how much it leaks.

use std::fmt;

use super::{LeakProfile, Operator};
use crate::modality::Modality;

/// What an [`Operator`] writes for an entity, and how much it leaks.
pub struct Treatment<M: Modality> {
    /// The instruction for what to write.
    pub replacement: M::Replacement,
    /// How much the replacement leaks about the original.
    pub leak_profile: LeakProfile,
}

impl<M: Modality> Treatment<M> {
    /// `replacement`, which leaks as `leak_profile`.
    pub fn new(replacement: M::Replacement, leak_profile: LeakProfile) -> Self {
        Self {
            replacement,
            leak_profile,
        }
    }

    /// `replacement`, which leaks as `operator` declares.
    pub fn declared<O: Operator<M> + ?Sized>(operator: &O, replacement: M::Replacement) -> Self {
        Self::new(replacement, operator.leak_profile())
    }
}

impl<M: Modality> Clone for Treatment<M>
where
    M::Replacement: Clone,
{
    fn clone(&self) -> Self {
        Self::new(self.replacement.clone(), self.leak_profile)
    }
}

impl<M: Modality> fmt::Debug for Treatment<M>
where
    M::Replacement: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Treatment")
            .field("replacement", &self.replacement)
            .field("leak_profile", &self.leak_profile)
            .finish()
    }
}

impl<M: Modality> PartialEq for Treatment<M>
where
    M::Replacement: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        self.replacement == other.replacement && self.leak_profile == other.leak_profile
    }
}
