//! Typed fields: what a field holds, and the new values it can take.
//!
//! A field is surfaced as text, so detection and redaction read every format
//! alike, but many fields hold more than text: a timestamp a format writes in
//! its own syntax, a number, a coordinate. A field's [`FieldKind`] says which,
//! and reads a redacted value as what the field can hold ([`FieldKind::read`])
//! or as nothing, when the field is removed instead. A format then writes the
//! value in its syntax, which is construction, not validation: what it writes
//! is valid by construction.
//!
//! A date or time is surfaced and read back in ISO 8601 ([`IsoDateTime`]),
//! whatever syntax its format writes it in, so a recognizer or an operator that
//! reads dates reads every format's.

mod number;
mod timestamp;

use std::fmt;

/// The date and the time of day an [`IsoDateTime`] is built from and read as.
pub use jiff::civil::{Date, Time};

pub use self::number::{Number, NumberForm};
pub use self::timestamp::{
    InvalidIsoDateTime, IsoDateTime, OffsetRule, Precision, Precisions, TimestampForm,
};

/// What a field holds, which decides the new values it can take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FieldKind {
    /// Any text.
    Text,
    /// A date or time, in the forms its syntax writes.
    Timestamp(TimestampForm),
    /// A number, of the form it holds.
    Number(NumberForm),
    /// Nothing but what it held, such as a coordinate or a code: changed at
    /// all, it is removed.
    Fixed,
}

impl FieldKind {
    /// The value a field of this kind takes for `text`, or `None` when it
    /// takes none and is removed: `text` is blank, is not of the field's kind
    /// or form, or the field is fixed.
    #[must_use]
    pub fn read(self, text: &str) -> Option<FieldValue> {
        if text.is_empty() {
            return None;
        }
        match self {
            Self::Text => Some(FieldValue::Text(text.to_owned())),
            Self::Timestamp(form) => text
                .parse()
                .ok()
                .filter(|value| form.admits(value))
                .map(FieldValue::Timestamp),
            Self::Number(form) => form.read(text).map(FieldValue::Number),
            Self::Fixed => None,
        }
    }
}

/// A new value a field takes, of its kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FieldValue {
    /// Any text, for a text field.
    Text(String),
    /// A date or time, of a form the field holds.
    Timestamp(IsoDateTime),
    /// A number, of the form the field holds.
    Number(Number),
}

impl fmt::Display for FieldValue {
    /// The value's canonical text: text as it is, a date or time in ISO 8601,
    /// a number as it was read.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::Timestamp(at) => at.fmt(f),
            Self::Number(number) => number.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_takes_only_values_it_holds() {
        let year = FieldKind::Timestamp(TimestampForm::new(
            Precisions::only(Precision::Year),
            OffsetRule::Forbidden,
        ));
        assert!(matches!(year.read("2024"), Some(FieldValue::Timestamp(_))));
        assert_eq!(year.read("2024-01"), None);
        assert_eq!(year.read("[DATE]"), None);
        assert_eq!(
            FieldKind::Text.read("[DATE]"),
            Some(FieldValue::Text("[DATE]".to_owned()))
        );
        assert_eq!(FieldKind::Text.read(""), None);
        assert_eq!(FieldKind::Fixed.read("51.5 N"), None);
        let count = FieldKind::Number(NumberForm::integer(32, true));
        assert!(matches!(count.read("12"), Some(FieldValue::Number(_))));
        assert_eq!(count.read("twelve"), None);
    }
}
