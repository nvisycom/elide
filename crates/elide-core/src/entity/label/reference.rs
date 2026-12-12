//! [`LabelRef`] lightweight reference.

use std::fmt;

use hipstr::HipStr;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::audit::AuditHash;

/// A lightweight reference to a [`Label`] by id, resolved through a catalog.
///
/// This is what detections and entities hold: cloning is cheap (short ids
/// inline into the [`HipStr`]), and the full [`Label`], with its localized
/// names and descriptions, is resolved on demand from a [`LabelCatalog`].
///
/// Ordered by id, and displayed as its id.
///
/// [`Label`]: crate::entity::Label
/// [`LabelCatalog`]: crate::entity::LabelCatalog
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, AuditHash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(transparent))]
#[cfg_attr(
    feature = "schema",
    schemars(description = "A reference to a label by its id.")
)]
pub struct LabelRef(#[cfg_attr(feature = "schema", schemars(with = "String"))] HipStr<'static>);

impl LabelRef {
    /// Reference a label by id.
    ///
    /// Accepts any id source, a `&'static str`, an owned `String`, a
    /// [`HipStr`]. For a `&'static str` literal known at compile time, prefer
    /// [`from_static`], which is `const`.
    ///
    /// [`from_static`]: Self::from_static
    pub fn new(name: impl Into<HipStr<'static>>) -> Self {
        Self(name.into())
    }

    /// Reference a label by a static id, in a `const` context.
    ///
    /// The `const` counterpart to [`new`] for a `&'static str` literal, so a
    /// `LabelRef` can be a `const`/`static` item with no runtime construction:
    ///
    /// ```
    /// # use elide_core::entity::LabelRef;
    /// const EMAIL: LabelRef = LabelRef::from_static("EMAIL_ADDRESS");
    /// assert_eq!(EMAIL.as_str(), "EMAIL_ADDRESS");
    /// ```
    ///
    /// [`new`]: Self::new
    pub const fn from_static(name: &'static str) -> Self {
        Self(HipStr::from_static(name))
    }

    /// Referenced label's name.
    pub const fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for LabelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&'static str> for LabelRef {
    /// A label ref from a `&'static str` literal, no allocation.
    fn from(name: &'static str) -> Self {
        Self::from_static(name)
    }
}

impl From<String> for LabelRef {
    /// A label ref that owns its name.
    fn from(name: String) -> Self {
        Self(HipStr::from(name))
    }
}

impl From<HipStr<'static>> for LabelRef {
    fn from(name: HipStr<'static>) -> Self {
        Self(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_ref_orders_and_displays_by_its_id() {
        let mut refs = [
            LabelRef::new("phone"),
            LabelRef::new("email"),
            LabelRef::new("iban"),
        ];
        refs.sort_unstable();
        assert_eq!(
            refs.map(|label| label.to_string()),
            ["email", "iban", "phone"]
        );
    }
}
