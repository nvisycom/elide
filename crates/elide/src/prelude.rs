//! The common imports for assembling a detection and redaction pipeline.
//!
//! A `use elide::prelude::*;` brings the engines ([`Analyzer`], [`Anonymizer`],
//! [`Deanonymizer`], [`Orchestrator`], and the [`FormatRegistry`] that decodes
//! a [`Document`] under a [`HiddenContentPolicy`], its [`ContentDisposition`]s, and
//! the [`ContentClass`]es and [`ContentCategory`]s they apply to),
//! the error types, the [`Recognizer`]/[`Operator`]/[`Modality`] contracts and
//! the [`Scope`] they run against, the reconciliation [`Layer`]s with their
//! usual strategies, and the common vocabulary, the modality markers (`Text`,
//! and the feature-gated `Image`/`Audio`/`Tabular`), `Entity`,
//! `LabelRef`, `LabelCatalog`, the [`builtins`] label set,
//! `Confidence`/`ConfidenceThreshold`, and `LanguageClaim`/`LanguageTag`. The
//! [`operators`] module comes along too, so `prelude::operators::*` reaches the
//! concrete operators without the longer path. The concrete recognizers and
//! backends are left out, they vary per use case and a few names collide, so
//! import those from [`recognition`].
//!
//! [`Analyzer`]: crate::detection::Analyzer
//! [`Anonymizer`]: crate::redaction::Anonymizer
//! [`Deanonymizer`]: crate::redaction::Deanonymizer
//! [`Orchestrator`]: crate::Orchestrator
//! [`FormatRegistry`]: crate::codec::FormatRegistry
//! [`Recognizer`]: crate::recognition::Recognizer
//! [`Operator`]: crate::redaction::Operator
//! [`HiddenContentPolicy`]: crate::content::HiddenContentPolicy
//! [`ContentDisposition`]: crate::content::ContentDisposition
//! [`ContentClass`]: crate::content::ContentClass
//! [`ContentCategory`]: crate::content::ContentCategory
//! [`Modality`]: crate::modality::Modality
//! [`Scope`]: crate::recognition::Scope
//! [`Layer`]: crate::detection::Layer
//! [`builtins`]: crate::entity::builtins
//! [`operators`]: crate::redaction::operators
//! [`recognition`]: crate::recognition

#[cfg(feature = "audio")]
#[doc(no_inline)]
pub use elide_audio::modality::Audio;
#[doc(no_inline)]
pub use elide_codec::Document;
#[doc(no_inline)]
pub use elide_core::content::{
    ContentCategory, ContentClass, ContentDisposition, HiddenContentPolicy,
};
#[doc(no_inline)]
pub use elide_core::entity::{Entity, LabelCatalog, LabelRef, builtins};
#[doc(no_inline)]
pub use elide_core::modality::Modality;
#[cfg(feature = "tabular")]
#[doc(no_inline)]
pub use elide_core::modality::tabular::Tabular;
#[doc(no_inline)]
pub use elide_core::modality::text::Text;
#[doc(no_inline)]
pub use elide_core::primitive::{Confidence, ConfidenceThreshold, LanguageClaim, LanguageTag};
#[doc(no_inline)]
pub use elide_core::recognition::{Recognizer, Scope};
#[doc(no_inline)]
pub use elide_core::redaction::Operator;
#[doc(no_inline)]
pub use elide_core::{Component, Error, ErrorKind, Result};
#[doc(no_inline)]
pub use elide_detection::{
    Analyzer, Layer,
    filter::ThresholdLayer,
    overlap::{
        FuseLayer, ReconcileLayer, Structural,
        group::{CrossLabel, SameLabel},
        scoring::MaxConfidence,
    },
};
#[doc(no_inline)]
pub use elide_engine::report::Report;
#[doc(no_inline)]
pub use elide_engine::{Orchestrator, PartId};
#[doc(no_inline)]
pub use elide_format::FormatRegistry;
#[cfg(feature = "image")]
#[doc(no_inline)]
pub use elide_image::modality::Image;
#[doc(no_inline)]
pub use elide_redaction::{Anonymizer, Deanonymizer, Rule, operators};
