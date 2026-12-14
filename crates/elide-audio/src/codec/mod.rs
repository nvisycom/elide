//! Codec adapters for audio: the WAV and MP3 formats on the codec contract.
//!
//! Each format decodes a clip into a [`Document`] of the clip itself, streamed
//! as one chunk and redacted by editing decoded samples, and, when the
//! resolved policy keeps properties, its tags: a text part of class
//! [`Properties`], a segment per tag value. What cannot be surfaced is
//! stripped at decode.
//!
//! Each format wraps this crate's [`AudioBuffer`] engine, which holds the
//! encoded bytes and decodes to samples only when a redaction is applied on
//! encode.
//!
//! [`AudioBuffer`]: crate::AudioBuffer
//! [`Document`]: elide_codec::Document
//! [`Properties`]: elide_core::content::ContentClass::Properties

#[cfg(feature = "_internal")]
mod macros;

#[cfg(feature = "_internal")]
mod audio_document;
#[cfg(feature = "_internal")]
mod audio_loader;
#[cfg(feature = "_internal")]
mod audio_stream;

#[cfg(feature = "mp3")]
mod mp3_handler;
#[cfg(feature = "wav")]
mod wav_handler;

#[cfg(all(test, feature = "_internal"))]
mod test_support;

#[cfg(feature = "mp3")]
pub use self::mp3_handler::format as mp3_format;
#[cfg(feature = "wav")]
pub use self::wav_handler::format as wav_format;
