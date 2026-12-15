//! Content: what a document's content is, and what to keep of it.
//!
//! Every piece of content has a [`ContentClass`] (the body, a document's
//! properties, a comment, a script), grouped into [`ContentCategory`]s. A
//! [`HiddenContentPolicy`] says, by category or class, whether hidden content
//! is stripped at decode, scanned as content, or flagged item by item (its
//! [`ContentDisposition`]). Each format settles it against what it can keep
//! into an [`EffectiveContentPolicy`], and the report says of everything
//! stripped who stripped it ([`StrippedBy`]). Re-exported from
//! [`elide_core::content`].

#[doc(inline)]
pub use elide_core::content::{
    ContentCategory, ContentClass, ContentDisposition, EffectiveContentPolicy, HiddenContentPolicy,
    StrippedBy,
};
