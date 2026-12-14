//! The decode/redact/encode engine behind [`AudioBuffer`].
//!
//! Compiled only when a format is enabled (the `_internal` marker). `duration`
//! and `redact` are shared across formats, as are the tag read and write in
//! `tags` the codec adapters use; `mp3` and `wav` are each gated on their own
//! format feature.
//!
//! [`AudioBuffer`]: crate::AudioBuffer

pub(crate) mod duration;
pub(crate) mod redact;
#[cfg(feature = "codec")]
pub(crate) mod tags;

#[cfg(feature = "mp3")]
pub(crate) mod mp3;
#[cfg(feature = "wav")]
pub(crate) mod wav;
