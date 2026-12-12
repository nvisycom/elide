//! Backend layer: the LLM backend contract and its shipped impls.
//!
//! An LLM backend for modality `M` is a [`Backend`] whose request is
//! [`LlmRequest<M>`] and whose response is
//! [`LlmResponse<M>`]. It turns a rendered prompt into the model's
//! structured candidate batch — a [`Candidates<M::Item>`], the typed batch the
//! model is asked to produce. A backend declares which modalities it serves by
//! which `Backend` impls it carries. Prompt wording lives in [`crate::prompt`];
//! localizing candidates into entities lives in the recognizer (via
//! [`LlmModality::lift`]).
//!
//! [`Candidates<M::Item>`]: crate::candidates::Candidates
//! [`LlmModality::lift`]: crate::backend::LlmModality::lift
//! [`LlmRequest<M>`]: LlmRequest
//! [`LlmResponse<M>`]: LlmResponse

#[cfg(feature = "rig")]
mod http;
mod llm_request;
mod llm_response;
#[cfg(any(test, feature = "mocks"))]
mod mock_backend;
#[cfg(feature = "rig")]
mod rig;

use elide_core::backend::Backend;

pub use self::llm_request::LlmRequest;
pub use self::llm_response::LlmResponse;
#[cfg(any(test, feature = "mocks"))]
#[cfg_attr(docsrs, doc(cfg(feature = "mocks")))]
pub use self::mock_backend::MockBackend;
#[cfg(feature = "rig")]
#[cfg_attr(docsrs, doc(cfg(feature = "rig")))]
pub use self::rig::{RigBackend, RigConfig};
pub use crate::modality::{Finding, Lifter, LlmModality};

/// An LLM [`Backend`], with the modality it serves recovered as an associated
/// type.
///
/// Auto-implemented for every [`Backend`] whose request is
/// [`LlmRequest<M>`] and whose response is
/// [`LlmResponse<M>`]: its [`Modality`] is that `M`.
/// This is what lets [`LlmRecognizer`] be generic over the
/// single type `B` and still name the modality it recognizes (as `B::Modality`),
/// instead of carrying a redundant second type parameter.
///
/// [`LlmRequest<M>`]: LlmRequest
/// [`LlmResponse<M>`]: LlmResponse
/// [`Modality`]: Self::Modality
/// [`LlmRecognizer`]: crate::LlmRecognizer
pub trait LlmBackend:
    Backend<Request = LlmRequest<Self::Modality>, Response = LlmResponse<Self::Modality>>
{
    /// The modality this backend extracts for.
    type Modality: LlmModality;
}

impl<M, B> LlmBackend for B
where
    M: LlmModality,
    B: Backend<Request = LlmRequest<M>, Response = LlmResponse<M>>,
{
    type Modality = M;
}
