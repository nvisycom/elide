//! Shared test support: re-exports the core [`Text`] modality types and the
//! codec round-trip driver. An in-memory [`Text`] reader/writer lives in
//! `elide_core::modality::text::TextDoc` (the `test-util` feature).
// A shared fixture exposes more than any one test uses.
#![allow(dead_code, unused_imports)]

pub use elide_core::modality::text::{SourceRef, Text, TextData, TextLocation, TextReplacement};

pub mod bytes;

// The codec round-trip driver and its asserts need the mock backends; gate
// them so the tests without mocks still compile this shared module.
#[cfg(feature = "mocks")]
pub mod asserts;
#[cfg(feature = "mocks")]
pub mod fixture;
#[cfg(feature = "mocks")]
pub mod orchestrator;
#[cfg(feature = "mocks")]
pub mod review;
