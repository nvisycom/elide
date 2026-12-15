#![forbid(unsafe_code)]
#![warn(unreachable_pub)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]

pub mod codec;
#[cfg(any(test, feature = "test-util"))]
#[cfg_attr(docsrs, doc(cfg(feature = "test-util")))]
pub mod test_util;

pub(crate) mod opc;

pub(crate) mod docx;
pub(crate) mod pptx;
pub(crate) mod text_package;
pub(crate) mod xlsx;
