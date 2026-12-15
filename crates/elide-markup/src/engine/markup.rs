//! [`Markup`]: what a rebuild wrote, in document order, as the item builder
//! reads it.

use std::ops::Range;

use elide_core::content::ContentClass;
#[cfg(feature = "html")]
use elide_core::entity::LabelRef;

/// What a rebuild wrote, in document order, as the item builder reads it: each
/// range is into the written text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Markup {
    /// An element's start tag at `tag`, its `name` as written, and whether it
    /// is `void`, closing nothing after it.
    Open {
        name: String,
        tag: Range<usize>,
        void: bool,
    },
    /// The end of the element last opened.
    Close,
    /// A text node's text, of `class` when not the body.
    Text {
        range: Range<usize>,
        class: Option<ContentClass>,
    },
    /// An attribute value at `value` of the element last opened, its name at
    /// `name`, of `class` when not the body.
    Attribute {
        name: Range<usize>,
        value: Range<usize>,
        class: Option<ContentClass>,
    },
    /// A CDATA section's payload at `inner`.
    #[cfg(feature = "xml")]
    Cdata { inner: Range<usize> },
    /// A comment's body at `inner`, the whole comment at `unit`.
    Comment {
        inner: Range<usize>,
        unit: Range<usize>,
    },
    /// The value at `value` of the field `name` of the document's properties,
    /// written as the markup at `unit`, `label` saying what it is. It is read
    /// apart from the markup around it, even where that is not read.
    #[cfg(feature = "html")]
    Property {
        name: String,
        label: LabelRef,
        value: Range<usize>,
        unit: Range<usize>,
    },
}

impl Markup {
    /// Each range the record holds.
    pub(super) fn ranges_mut(&mut self) -> impl Iterator<Item = &mut Range<usize>> {
        let (first, second) = match self {
            Self::Open { tag, .. } => (Some(tag), None),
            Self::Close => (None, None),
            Self::Text { range, .. } => (Some(range), None),
            Self::Attribute { name, value, .. } => (Some(name), Some(value)),
            #[cfg(feature = "xml")]
            Self::Cdata { inner } => (Some(inner), None),
            Self::Comment { inner, unit } => (Some(inner), Some(unit)),
            #[cfg(feature = "html")]
            Self::Property { value, unit, .. } => (Some(value), Some(unit)),
        };
        [first, second].into_iter().flatten()
    }
}

/// The local name of the markup name `name`: past its namespace prefix
/// (`ns:attr`), if any.
pub(crate) fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}
