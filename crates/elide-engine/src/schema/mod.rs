//! The [`Schema`] that reads a stored report, review, or artifacts back.
//!
//! A [`Report`], an [`AppliedReport`], a [`Review`], and an [`Artifacts`]
//! cross a process boundary in their serialized form, and are read back
//! against their digest by a [`Schema`], which routes each part to its
//! registered modality.
//!
//! A serialized form drops each part's concrete modality type, tagging the
//! part with its modality name instead, and deserialization is not
//! object-safe, so a [`Schema`] keeps a parser per registered modality, and
//! the seed visitors in `serde` replay each buffered part through it. With
//! the `schema` feature, the hand-written `JsonSchema` of each form lives in
//! `json`.
//!
//! [`Report`]: crate::report::Report
//! [`AppliedReport`]: crate::report::AppliedReport
//! [`Review`]: crate::review::Review
//! [`Artifacts`]: crate::report::Artifacts

mod digest;
#[cfg(feature = "schema")]
mod json;
mod modality;
mod nested;
mod registry;
mod serde;

#[cfg(feature = "schema")]
pub use self::digest::StoredSchema;
pub use self::digest::{Stored, digest};
pub(crate) use self::digest::{
    charset_fields, coverage_fields, part_fields, stripped_fields, walk_fields,
};
pub use self::modality::SerdeModality;
pub use self::nested::{SchemaPending, StoredSeed};
pub use self::registry::Schema;
pub(crate) use self::serde::Erased;
