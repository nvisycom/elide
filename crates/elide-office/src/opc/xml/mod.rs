//! The XML layer: the edit and span engines over a part, and the rules they
//! share.
//!
//! The namespace-aware [`edit`] engine sanitizes a part by cutting byte ranges,
//! and the [`span`] engine locates and rewrites its redactable text. Both share
//! the namespaces, the text attributes, and the relationship references.

pub(crate) mod attributes;
pub(crate) mod edit;
pub(crate) mod ns;
pub(crate) mod references;
pub(crate) mod span;
