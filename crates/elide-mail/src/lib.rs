#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]
// The primitives, the outline, and the sanitizer are unused until the EML
// format, next in the stack, reads and writes messages with them.
#![allow(dead_code, unused_imports)]

#[cfg(feature = "eml")]
mod edit;
#[cfg(feature = "eml")]
mod encoding;
#[cfg(feature = "eml")]
mod header;
#[cfg(feature = "eml")]
mod message;
#[cfg(feature = "eml")]
mod sanitize;
