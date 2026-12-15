//! The markup engine HTML and XML both run on, knowing neither dialect.
//!
//! The [`Dialect`] trait names what a dialect is: its format, how its text is
//! grouped into passages ([`Reading`]), the character references it reads,
//! where it declares its charset, and one `write` under its [`Rules`]; its
//! `rebuild` and `check` are written over that. A rebuild writes through one
//! [`Output`] (text, offsets, what was left out, and the [`Markup`] written);
//! `items` builds the item stream from that record, `address` maps each value
//! back onto the raw bytes, and [`escape`] writes a changed value back as its
//! dialect escapes it. [`charset`] reads the XML declaration and keeps a
//! declaration true; its byte helpers serve HTML's prescan too, as XHTML opens
//! with an XML declaration.

mod address;
pub(crate) mod charset;
mod document;
pub(crate) mod escape;
mod items;
pub(crate) mod markup;
pub(crate) mod output;
mod percent;
pub(crate) mod reading;
mod sink;
#[cfg(test)]
pub(crate) mod test_util;

use elide_codec::content::Charset;
use elide_codec::{Format, FormatId};
use elide_core::Result;
use elide_core::content::EffectiveContentPolicy;

use self::charset::Declaration;
use self::document::Loader;
use self::output::{Mode, Output, not_rebuilt};
use self::reading::Reading;
use crate::references::CharacterReferences;

/// A markup dialect: how its documents are rebuilt and read.
pub(crate) trait Dialect: 'static {
    /// The format its documents are decoded as.
    const FORMAT_ID: FormatId;
    /// The file extensions its format is resolved by.
    const EXTENSIONS: &'static [&'static str];
    /// The content types its format is resolved by.
    const CONTENT_TYPES: &'static [&'static str];
    /// How the engine groups its text.
    const READING: Reading;
    /// The rules its character references are read and written by.
    const REFERENCES: CharacterReferences;

    /// The charset declaration the rebuilt `text` makes, which is kept true.
    fn declaration(text: &[u8]) -> Option<Declaration>;

    /// The charset declaration the document `bytes` make, read before they are
    /// text: by default, [`declaration`]'s.
    ///
    /// [`declaration`]: Self::declaration
    fn prescan(bytes: &[u8]) -> Option<Declaration> {
        Self::declaration(bytes)
    }

    /// `text` written from its allowlist under `rules`, recording what `mode`
    /// says.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the markup cannot be read, or the
    /// policy refuses it: a refusal is the input's, so it is reported as
    /// malformed on purpose. [`ErrorKind::ResourceLimit`] past a bound the
    /// dialect reads within.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    /// [`ErrorKind::ResourceLimit`]: elide_core::ErrorKind::ResourceLimit
    fn write(text: &str, rules: Rules<'_>, mode: Mode) -> Result<Output>;

    /// `text` rebuilt from its allowlist under `rules`.
    ///
    /// # Errors
    ///
    /// The errors of [`write`].
    ///
    /// [`write`]: Self::write
    fn rebuild(text: &str, rules: Rules<'_>) -> Result<Output> {
        Self::write(text, rules, Mode::Full)
    }

    /// Check that `text` is what a rebuild writes: rebuilding it changes
    /// nothing. What the rebuild left out is read only to say why it is not.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Sanitization`] if a rebuild would change `text`, or the
    /// errors of [`write`].
    ///
    /// [`ErrorKind::Sanitization`]: elide_core::ErrorKind::Sanitization
    /// [`write`]: Self::write
    fn check(text: &str, rules: Rules<'_>) -> Result<()> {
        if Self::write(text, rules, Mode::Text)?.text == text {
            return Ok(());
        }
        let out = Self::write(text, rules, Mode::Full)?;
        Err(not_rebuilt(text, &out.text, &out.stripped))
    }
}

/// What a rebuild writes under: the policy, and the charset it writes in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules<'a> {
    pub(crate) policy: EffectiveContentPolicy,
    #[cfg_attr(
        not(feature = "html"),
        expect(dead_code, reason = "XML is written as it was read")
    )]
    pub(crate) charset: &'a Charset,
}

/// The [`Format`] of the dialect `D`.
pub(crate) fn format<D: Dialect>() -> Format {
    Format::with_document_loader(D::FORMAT_ID, Loader::<D>::new())
        .with_extensions(D::EXTENSIONS.iter().copied())
        .with_content_types(D::CONTENT_TYPES.iter().copied())
        .with_surfaces(D::READING.surfaces.iter().copied())
}
