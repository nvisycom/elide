//! Entity-assertion macros shared by the test suites of detecting crates.
//!
//! They serve this crate and the downstream crates that detect entities. They
//! are `macro_rules!` rather than functions so a failure is reported at
//! the *test* call site (like `assert_eq!`), and each takes one or more labels
//! in a single call. They operate on any slice of [`Entity<M>`], so a text,
//! tabular, or image suite uses the same assertions. An entity detection
//! [dropped] is no finding, so they pass over it.
//!
//! Gated behind the `test-util` feature and intended for `[dev-dependencies]`:
//! `elide-core = { ..., features = ["test-util"] }`, then
//! `use elide_core::{assert_label_present, assert_label_absent};`.
//!
//! [`Entity<M>`]: crate::entity::Entity
//! [dropped]: crate::entity::Entity::is_dropped

/// Assert that some detected entity carries each given label.
///
/// Accepts one or more labels; fails with the full label list on the first that
/// is missing.
///
/// ```ignore
/// assert_label_present!(entities, EMAIL);
/// assert_label_present!(entities, EMAIL, PHONE, IBAN);
/// ```
#[macro_export]
macro_rules! assert_label_present {
    ($entities:expr, $($label:expr),+ $(,)?) => {{
        let entities = &$entities;
        let found: ::std::vec::Vec<_> = entities.iter().filter(|e| !e.is_dropped()).collect();
        $(
            let label = $label;
            assert!(
                found.iter().any(|e| *e.label() == label),
                "expected an entity labeled {:?}; found {:?}",
                label,
                found.iter().map(|e| e.label().clone()).collect::<::std::vec::Vec<_>>(),
            );
        )+
    }};
}

/// Assert that no detected entity carries any of the given labels.
///
/// The negative of [`assert_label_present!`], for precision cases where a weak
/// or shaped-but-not-real value must not be flagged at all. Accepts one or more
/// labels.
///
/// ```ignore
/// assert_label_absent!(entities, PHONE_NUMBER);
/// ```
#[macro_export]
macro_rules! assert_label_absent {
    ($entities:expr, $($label:expr),+ $(,)?) => {{
        let entities = &$entities;
        $(
            let label = $label;
            let found = entities
                .iter()
                .filter(|e| !e.is_dropped() && *e.label() == label)
                .count();
            assert!(
                found == 0,
                "expected no entity labeled {:?}, but found {found}",
                label,
            );
        )+
    }};
}
