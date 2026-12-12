//! Audio-modality operators: interval treatments.
//!
//! [`Beep`] overlays a tone across an entity's time range; [`Cover`] silences
//! it. Re-exported from [`operators`]; this module is an internal
//! grouping.
//!
//! [`Cover`]: crate::operators::Cover
//! [`operators`]: super

mod beep;

pub use self::beep::Beep;
