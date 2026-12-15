//! Ready-made documents and helpers for testing against the facade.
//!
//! Each format crate's fixtures, under the format's name, present when that
//! format is enabled: [`office`] with `codec-docx`, `codec-pptx`, or
//! `codec-xlsx`; [`image`] with `image`; [`pdf`] with `codec-pdf`; [`audio`]
//! with `audio`.
//!
//! ```
//! # #[cfg(feature = "codec-docx")]
//! let docx = elide::test_util::office::docx_with_comment();
//! ```
//!
//! Test scaffolding, not part of the shipped surface.

#[cfg(feature = "audio")]
#[doc(inline)]
pub use elide_audio::test_util as audio;
#[cfg(feature = "image")]
#[doc(inline)]
pub use elide_image::test_util as image;
#[cfg(any(feature = "codec-docx", feature = "codec-pptx", feature = "codec-xlsx"))]
#[doc(inline)]
pub use elide_office::test_util as office;
#[cfg(feature = "codec-pdf")]
#[doc(inline)]
pub use elide_pdf::test_util as pdf;
