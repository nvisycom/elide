//! Typed fields: what a field holds, and the values a redacted text becomes.
//!
//! A field is surfaced as text, so detection and redaction read every format
//! alike, but many fields hold more than text: a timestamp a format writes in
//! its own syntax, a number, a coordinate. A field's [`FieldKind`] says which:
//! it surfaces the field's stored text ([`FieldKind::surfaced`]), and reads a
//! redacted text back as the value the field is written as, or as nothing,
//! when the field is removed instead ([`FieldKind::read`]). A format defines
//! the kinds its fields hold, or takes a [`StandardKind`].
//!
//! A date or time is surfaced and read back in ISO 8601 ([`IsoDateTime`]),
//! whatever syntax its format writes it in, so a recognizer or an operator that
//! reads dates reads every format's. A kind reads one with a
//! [`TimestampForm`], and a number with a [`NumberForm`].

mod number;
mod timestamp;

/// The date and the time of day an [`IsoDateTime`] is built from and read as.
pub use jiff::civil::{Date, Time};

pub use self::number::{Number, NumberForm};
pub use self::timestamp::{
    InvalidIsoDateTime, IsoDateTime, OffsetRule, Precision, Precisions, TimestampForm,
};

/// What a field holds, which decides the text it is surfaced as and the values
/// a redacted text becomes.
pub trait FieldKind {
    /// What a field of this kind is written as, in its format's syntax.
    type Value;

    /// The text a field of this kind holding `stored` is surfaced as: a date
    /// in ISO 8601, whatever syntax stores it. Text it cannot read is
    /// surfaced as it is.
    fn surfaced(&self, stored: String) -> String {
        stored
    }

    /// The value a field of this kind is written as for the redacted `text`,
    /// never blank, or `None` when it takes none and is removed: `text` is not
    /// of the field's kind, or cannot be written in its format's syntax.
    fn read(&self, text: &str) -> Option<Self::Value>;
}

/// The kinds of value most fields hold, each written as its canonical text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StandardKind {
    /// Any text.
    Text,
    /// A date or time, in the forms its syntax writes, written in ISO 8601.
    Timestamp(TimestampForm),
    /// A number, of the form it holds.
    Number(NumberForm),
    /// Nothing but what it held, such as a coordinate or a code: changed at
    /// all, it is removed.
    Fixed,
}

impl FieldKind for StandardKind {
    type Value = String;

    fn read(&self, text: &str) -> Option<String> {
        match self {
            Self::Text => Some(text.to_owned()),
            Self::Timestamp(form) => form.read(text).map(|at| at.to_string()),
            Self::Number(form) => form.read(text).map(|number| number.to_string()),
            Self::Fixed => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_takes_only_values_it_holds() {
        let year = StandardKind::Timestamp(TimestampForm::new(
            Precisions::only(Precision::Year),
            OffsetRule::Forbidden,
        ));
        assert_eq!(year.read("2024").as_deref(), Some("2024"));
        assert_eq!(year.read("2024-01"), None);
        assert_eq!(year.read("[DATE]"), None);
        assert_eq!(StandardKind::Text.read("[DATE]").as_deref(), Some("[DATE]"));
        assert_eq!(StandardKind::Fixed.read("51.5 N"), None);
        let count = StandardKind::Number(NumberForm::integer(32, true));
        assert_eq!(count.read("+012").as_deref(), Some("12"));
        assert_eq!(count.read("twelve"), None);
    }
}
