#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]

#[cfg(feature = "conformance")]
pub mod conformance;
pub mod content;
mod contract;
#[cfg(feature = "extract")]
pub mod extract;
#[cfg(feature = "mocks")]
pub mod mocks;
pub mod string;

pub use self::contract::{
    Blob, Decoded, Document, DocumentLoader, Encode, EncodeContext, Format, FormatId, LeafDocument,
    Loader, LocalId, Native, Stream, StreamMut, Stripped, StrippedContent, TypedStream,
};
