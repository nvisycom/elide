//! Synthetic-value generators for [`Pseudonymize`], behind [`Generator`].
//!
//! [`Pseudonymize`]: crate::operators::Pseudonymize
//! [`Generator`]: elide_core::redaction::Generator

mod random;

pub use self::random::RandomToken;
