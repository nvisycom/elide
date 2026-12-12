//! Recognizer layer: the LLM-driven [`LlmRecognizer`].
//!
//! `LlmRecognizer<B>` composes an [`LlmBackend`] `B`
//! with a [`Prompt`] for the modality `B` serves (see
//! [`crate::prompt`]); the recognizer holds an `Arc<dyn Prompt<B::Modality>>` and
//! dispatches through it.
//!
//! [`LlmBackend`]: crate::backend::LlmBackend
//! [`Prompt`]: crate::prompt::Prompt

mod llm_recognizer;

pub use self::llm_recognizer::LlmRecognizer;
