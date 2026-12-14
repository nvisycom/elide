//! What a PDF carries, each read from a [`Pdf`] and redacted through an
//! [`Edit`] of it.
//!
//! That is its [`text`], embedded [`image`]s, [`attachment`]s, document
//! [`properties`], [`outline`], and (feature `render`) its pages as images
//! ([`page`]).
//!
//! Each module has the same shape: `mod.rs` holds its [`Read`] and [`Redact`]
//! types and the types they speak, `read` reads it, and `redact` redacts it.
//!
//! [`Pdf`]: crate::pdf::Pdf
//! [`Edit`]: crate::pdf::Edit
//! [`Read`]: crate::pdf::Read
//! [`Redact`]: crate::pdf::Redact

pub(crate) mod attachment;
pub(crate) mod image;
pub(crate) mod outline;
#[cfg(feature = "render")]
pub(crate) mod page;
pub(crate) mod properties;
pub(crate) mod text;
