//! [`LeakProfile`]: what an operator's output leaks about the original.

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::audit::AuditHash;

/// What a redacted output leaks about the original it replaced.
///
/// It measures what survives of the value itself: its content, or its extent.
/// Where the value sat (which sentence, cell, or second of audio) is not
/// counted, since every treatment keeps its surroundings.
///
/// Variants are ordered from most-leaky to least-leaky, so
/// `Exposed < Recoverable < Partial < Irrecoverable`. Surfaced through
/// [`Operator::leak_profile`] for policy authoring and audit reporting.
///
/// [`Operator::leak_profile`]: crate::redaction::Operator::leak_profile
// Explicit discriminants: the variant order is the leak ordering (`Exposed <
// Recoverable < Partial < Irrecoverable`, via `Ord`, driving safest-operator
// arbitration) *and* a profile is digested as its discriminant. Both the order
// and the values are load-bearing, so pin them, keep the ascending
// least-to-most-redacted order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, AuditHash)]
#[repr(u8)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "What a redacted output leaks about the value it replaced: its content, or \
        its extent. Where the value sat is not counted, since every treatment keeps \
        its surroundings.\n\
        \n\
        From most to least leaky: `exposed`, `recoverable`, `partial`, \
        `irrecoverable`."
    )
)]
pub enum LeakProfile {
    /// The value itself survives in the output, as it was: nothing is hidden.
    Exposed = 0,
    /// The value's content can be recovered from the output given the right
    /// metadata: an encryption key, the token vault or pseudonym map, or the
    /// candidate entity list against a hash.
    Recoverable = 1,
    /// Part of the value survives: some of its content (masked digits, a date's
    /// year, a bucket, a blur), or its extent (a cover's length, a box's size,
    /// a stretch of silence).
    Partial = 2,
    /// Nothing of the value survives: neither its content nor its extent.
    Irrecoverable = 3,
}

impl LeakProfile {
    /// Whether the output hides anything of the value: every profile but
    /// [`Exposed`].
    ///
    /// [`Exposed`]: Self::Exposed
    #[must_use]
    pub fn withholds(self) -> bool {
        self != Self::Exposed
    }
}
