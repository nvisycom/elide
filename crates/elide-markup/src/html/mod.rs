//! The HTML format: HTML parsed as a browser parses it, over the markup engine.
//!
//! A sanitizer that classifies a different tree than the browser builds cannot
//! promise that what it calls hidden is hidden, so the rebuild works on the
//! browser's own tree:
//!
//! 1. **Parse as a browser does.** html5ever (the WHATWG algorithm, scripting
//!    on) builds a small arena tree ([`dom`]); template contents are their own
//!    fragment. The input is fed in chunks split before each `<`, so a text or
//!    attribute value is mapped back to the source only where its source span
//!    decodes to it, and is otherwise left unmapped, never mapped wrong.
//! 2. **Decide on the tree, in one walk.** An element never displayed (`hidden`
//!    but `until-found`, a hidden `<input>`, a closed `<dialog>`, `<template>`
//!    contents, SVG whose `display` reads as CSS `none`, MathML phantoms and
//!    annotations) makes its subtree undisplayed. The allowlists ([`allow`],
//!    [`meta`], [`url`]) decide the rest: active content goes, comments are
//!    comment content, `<meta>` fields are properties, each kept or stripped by
//!    the effective policy and recorded by class.
//! 3. **Write canonically** ([`write`]): explicit end tags, attributes once
//!    and double-quoted, one escape for text and values, a `<style>` body raw.
//!    Each surfaced text, value, comment and `<meta>` field is recorded with
//!    its output range and class as it is written. Visibility controls
//!    (`hidden`, an input's `type`, SVG `display` and `visibility`, `style`)
//!    are structure, never segments.
//! 4. **Check the fixed point.** The output is parsed, sanitized and written
//!    again and must come back byte for byte, at decode and at encode, so a
//!    browser builds from it exactly the tree that was classified. A tree that
//!    does not round-trip is refused.
//!
//! Untouched bytes are canonicalized (references normalized, quoting unified,
//! implied end tags written, repeated attributes dropped), and output follows
//! the browser's tree (foster-parented table content moves before its table).
//! A `<noscript>` body, unseen with scripting on, is always removed. A tree
//! nested deeper than 512 elements or a tag with more than 1024 attributes is
//! refused as a resource limit, which keeps parsing linear.

mod allow;
mod charset;
mod dialect;
mod dom;
mod meta;
mod scan;
mod url;
mod write;

use elide_codec::Format;

use self::dialect::Html;
use crate::engine;

/// The HTML [`Format`], resolved by `.html`/`.htm` and `text/html`.
///
/// Beside its body, it surfaces form fields' values and alternative text as
/// segments of the body, as it does comments and content never displayed when
/// kept, and its `<meta>` fields as a stream of its properties, a segment per
/// field.
pub fn format() -> Format {
    engine::format::<Html>()
}

#[cfg(test)]
mod tests;
