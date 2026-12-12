//! Backend decorators that pick *which* backend serves a request.
//!
//! [`LanguageRouted`] dispatches each request to a backend registered for its
//! language (a language-specific NER, STT, or OCR model), falling back to a
//! default backend for unhinted or unrouted languages. [`FallbackRouted`] calls
//! a primary backend and routes a call it failed to a fallback, so an outage of
//! one provider is served by another. Each is itself a
//! [`Backend`], so they compose with each other and
//! with the other decorators.
//!
//! [`Backend`]: elide_core::backend::Backend

mod fallback;
mod language;

pub use self::fallback::FallbackRouted;
pub use self::language::LanguageRouted;
