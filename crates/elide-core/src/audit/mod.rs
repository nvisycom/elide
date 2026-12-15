//! The per-entity [`AuditLog`]: a tamper-evident DAG of [`AuditEvent`]s.
//!
//! The trail is [`AuditLog`], each step an [`AuditEvent`] whose [`AuditKind`]
//! carries what happened. What each kind records is grouped by the stage of an
//! entity's life that records it, in order:
//!
//! - [`recognition`]: what starts the entity, a recognizer's match or a
//!   format's flagged item;
//! - [`detection`]: what detection did to it after, fusing, arbitrating,
//!   scoring, and leaving it out;
//! - [`review`]: a reviewer's inclusions and decisions;
//! - [`redaction`]: the operator picked to hide it, and its execution.

pub mod detection;
mod digest;
mod event;
mod hash;
mod log;
mod query;
pub mod recognition;
pub mod redaction;
pub mod review;
mod standing;
#[cfg(test)]
mod tests;
mod verify;
mod visibility;

pub use self::digest::AuditDigest;
pub use self::event::{Actor, AuditEvent, AuditEventView, AuditKind, AuditKindTag};
pub use self::hash::{AuditHash, AuditHasher};
pub use self::log::AuditLog;
pub use self::standing::Standing;
pub use self::visibility::{Disclosure, Visibility};
