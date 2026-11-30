//! The per-entity [`AuditLog`]: a tamper-evident DAG of [`AuditEvent`]s.
//!
//! [`AuditLog`]: crate::entity::audit::AuditLog

mod attribution;
mod event;
mod hash;
mod log;
mod query;
mod rule_match;
mod standing;
#[cfg(test)]
mod tests;
mod verify;

pub use self::attribution::{Attribution, CitedAttribution, FreeformAttribution};
pub use self::event::{
    Actor, Annotated, AuditEvent, AuditKind, Calibrated, Contested, Dropped, Flagged, Fused,
    Included, Manual, ManualIntent, Model, ModelId, Pattern, PatternRule, Redacted, Refined,
    Resolved, Selected,
};
pub use self::hash::AuditHash;
pub(crate) use self::hash::AuditHasher;
pub use self::log::AuditLog;
pub use self::rule_match::RuleMatch;
pub use self::standing::Standing;
