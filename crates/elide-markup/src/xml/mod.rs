//! The XML format: strict, well-formed XML over the shared markup engine.
//!
//! Before its text is read, a document is rebuilt ([`rebuild`]): the document
//! as parsed, without processing instructions, its document type, XInclude
//! (whose namespace is compared with its references decoded), or, unless the
//! policy keeps them, comments. A document whose root is an XInclude is
//! refused, as is a document type that declares entities or names an external
//! one: the text its references stand for is never extracted, so it would ship
//! past detection.

mod dialect;
mod rebuild;
mod tag;

use elide_codec::Format;

use self::dialect::Xml;
use crate::engine;

/// The XML [`Format`], resolved by `.xml` and the XML content types.
///
/// Beside its body, it surfaces comments, when kept, as segments of the body.
pub fn format() -> Format {
    engine::format::<Xml>()
}

#[cfg(test)]
mod tests;
