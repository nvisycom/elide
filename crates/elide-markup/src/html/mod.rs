//! The HTML format: HTML parsed as a browser parses it, over the markup engine.
//!
//! What its rebuild keeps and why is in `docs/design/html-sanitizer.md`.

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
