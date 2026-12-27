#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]
// The primitives are unused until the EML format, next in the stack, reads
// and writes messages with them.
#![allow(dead_code, unused_imports)]

#[cfg(feature = "eml")]
mod edit;
#[cfg(feature = "eml")]
mod encoding;
#[cfg(feature = "eml")]
mod header;
