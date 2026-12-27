//! eml and mbox scenarios.
#![allow(dead_code)]

mod attachment;
mod charsets;
#[cfg(feature = "codec-mbox")]
mod mailbox;
mod message;
mod readback;
