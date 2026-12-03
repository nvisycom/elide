#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]

#[cfg(feature = "eml")]
mod edit;
#[cfg(feature = "eml")]
mod eml;
#[cfg(feature = "eml")]
mod encoding;
#[cfg(feature = "eml")]
mod header;
#[cfg(feature = "mbox")]
mod mbox;
#[cfg(feature = "eml")]
mod message;
#[cfg(feature = "eml")]
mod sanitize;

#[cfg(feature = "eml")]
#[cfg_attr(docsrs, doc(cfg(feature = "eml")))]
pub use self::eml::format as eml_format;
#[cfg(feature = "mbox")]
#[cfg_attr(docsrs, doc(cfg(feature = "mbox")))]
pub use self::mbox::format as mbox_format;
