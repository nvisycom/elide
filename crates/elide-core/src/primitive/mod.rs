//! Validated primitive newtypes shared across the domain model.
//!
//! - [`Color`], an 8-bit RGB color a cover is drawn in;
//! - [`Confidence`] (a produced score) and [`ConfidenceThreshold`] (a
//!   configured cutoff), range-checked over `0.0..=1.0`;
//! - [`Multiplier`], a checked factor a confidence is scaled by;
//! - [`FixedScale`], the fixed-point steps the fractional values an audit hash
//!   covers are stored in;
//! - [`LanguageTag`], a validated BCP 47 language tag;
//! - [`CountryCode`], an ISO 3166-1 country;
//! - [`UnitBoundingBox`], a `0.0..=1.0` normalized box locating an entity on a
//!   rendered medium (a PDF page, an image) independently of its pixel size;
//!
//! Each wraps a well-validated representation so an invalid value cannot be
//! constructed and downstream code never has to re-check.
//!
//! Modality-specific recognition artifacts live with their modality: a
//! `Transcription` in the audio crate, a `Layout` in the image crate.

mod color;
mod component;
mod confidence;
mod fixed;
mod language;
mod multiplier;
mod region;
mod unit_bounding_box;

pub use self::color::Color;
pub use self::component::ComponentId;
pub use self::confidence::{Confidence, ConfidenceThreshold};
pub use self::fixed::FixedScale;
pub use self::language::{LanguageClaim, LanguageSource, LanguageTag, LocalizedText};
pub use self::multiplier::Multiplier;
pub use self::region::CountryCode;
pub use self::unit_bounding_box::UnitBoundingBox;
