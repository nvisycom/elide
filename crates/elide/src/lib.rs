#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]

pub mod backend;
pub mod content;
pub mod detection;
pub mod enrichment;
pub mod modality;
pub mod primitive;
pub mod recognition;
pub mod redaction;

pub mod codec;
#[cfg(feature = "test-util")]
#[cfg_attr(docsrs, doc(cfg(feature = "test-util")))]
pub mod test_util;

#[doc(inline)]
pub use elide_core::audit;
#[doc(inline)]
pub use elide_core::entity;
#[doc(inline)]
pub use elide_core::{Component, Error, ErrorKind, Result};
// The orchestration engine: the `Orchestrator` at the root, and its reports,
// reviews, and the schema that reads them back, each in its own module.
#[doc(inline)]
pub use elide_engine::{EraseFlagged, Orchestrator, PartId, report, review, schema};

pub mod prelude;

/// The derives' path to `elide-core` for a crate that depends only on this
/// facade.
#[doc(hidden)]
pub use elide_core as __core;

/// The book's examples, one item per chapter, compiled as doctests. The book is
/// not published with the crate, so this only builds in the repository, and
/// only with the features its chapters use (CI tests with `--all-features`).
#[cfg(all(
    doctest,
    feature = "mocks",
    feature = "llm-rig",
    feature = "codec-txt",
    feature = "codec-html",
    feature = "codec-png",
    feature = "codec-docx",
    feature = "codec-wav",
    feature = "operator-aes",
    feature = "ratelimit",
    feature = "routing",
))]
mod book {
    macro_rules! chapters {
        ($($name:ident: $file:literal),* $(,)?) => {
            $(
                #[doc = include_str!(concat!("../../../book/src/", $file))]
                struct $name;
            )*
        };
    }

    chapters! {
        Introduction: "introduction.md",
        Installation: "installation.md",
        FirstRedaction: "first-redaction.md",
        Concepts: "concepts.md",
        Analyzers: "analyzers.md",
        Patterns: "patterns.md",
        Ner: "ner.md",
        Llm: "llm.md",
        Reconciling: "reconciling.md",
        RecognizerDecorators: "recognizer-decorators.md",
        Rules: "rules.md",
        Operators: "operators.md",
        Reversible: "reversible.md",
        Formats: "formats.md",
        Containers: "containers.md",
        HiddenContent: "hidden-content.md",
        Review: "review.md",
        AppliedReports: "applied-reports.md",
        Metadata: "metadata.md",
        Images: "images.md",
        Audio: "audio.md",
        Backends: "backends.md",
        RateLimits: "rate-limits.md",
        Routing: "routing.md",
        Failover: "failover.md",
        CustomRecognizers: "custom-recognizers.md",
        CustomBackends: "custom-backends.md",
        Features: "features.md",
    }
}
