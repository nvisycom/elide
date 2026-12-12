//! BCP 47 language tag.

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use hipstr::HipStr;
use oxilangtag::LanguageTag as RawLanguageTag;

use crate::audit::{AuditHash, AuditHasher};
use crate::{Error, Result};

/// A well-formed [BCP 47] language tag, such as `en`, `en-US`, or `zh-Hant-HK`.
///
/// Wraps [`oxilangtag::LanguageTag`] over a [`HipStr`] backing store, so short
/// tags (the overwhelming common case) stay inline without a heap allocation.
/// Parsing validates the tag's structure up front, and deserializing parses the
/// same way; the newtype therefore guarantees that any `LanguageTag` value in
/// the model is syntactically valid.
///
/// Used to record the language a recognizer is scoped to, or the detected
/// language of a span of content.
///
/// [BCP 47]: https://www.rfc-editor.org/info/bcp47
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(transparent))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "A well-formed BCP 47 language tag, such as `en`, `en-US`, or `zh-Hant-HK`. A \
        malformed tag is refused.\n\
        \n\
        Records the language a recognizer is scoped to, or the detected language of \
        a span of content."
    )
)]
pub struct LanguageTag(
    #[cfg_attr(feature = "schema", schemars(with = "String"))] RawLanguageTag<HipStr<'static>>,
);

impl LanguageTag {
    /// Parse and validate a BCP 47 language tag.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if `tag` is not a well-formed BCP 47 tag.
    ///
    /// [`ErrorKind::MalformedInput`]: crate::ErrorKind::MalformedInput
    pub fn parse(tag: impl Into<HipStr<'static>>) -> Result<Self> {
        RawLanguageTag::parse(tag.into())
            .map(Self)
            .map_err(|e| Error::malformed(format!("invalid language tag: {e}")))
    }

    /// Primary language subtag (e.g. `"en"` for `"en-US"`).
    pub fn primary_subtag(&self) -> &str {
        self.0.primary_language()
    }

    /// Region subtag, if present (e.g. `"US"` for `"en-US"`).
    pub fn region(&self) -> Option<&str> {
        self.0.region()
    }

    /// Full tag as a string slice.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The canonical English tag (`"en"`).
    ///
    /// The conventional default across the workspace: the language every
    /// localized [`Label`] is required to carry, and the fallback when a
    /// requested locale is absent. English leads NER and LLM coverage, so it is
    /// the safe universal baseline.
    ///
    /// [`Label`]: crate::entity::Label
    pub fn english() -> Self {
        // Parse once (BCP 47 validation) and clone the cached tag, `"en"`
        // inlines into `HipStr`, so the clone does not allocate. This is a
        // hot-path helper (the localization fallback calls it per label).
        static ENGLISH: LazyLock<LanguageTag> = LazyLock::new(|| {
            LanguageTag::parse(HipStr::from_static("en")).expect("`en` is a valid language tag")
        });
        ENGLISH.clone()
    }

    /// Whether this tag matches `other` at the primary-language level.
    ///
    /// Compares only the primary language subtag, so a broad tag matches its
    /// regional refinements: `"en"` matches `"en-US"` and `"en-GB"` (and vice
    /// versa), while `"en"` does not match `"fr"`. Used to decide whether a
    /// language-scoped recognizer rule applies to a hinted content language.
    pub fn matches(&self, other: &LanguageTag) -> bool {
        self.primary_subtag()
            .eq_ignore_ascii_case(other.primary_subtag())
    }
}

/// Digested as its tag text.
impl AuditHash for LanguageTag {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(self.as_str());
    }
}

impl FromStr for LanguageTag {
    type Err = Error;

    fn from_str(tag: &str) -> Result<Self> {
        Self::parse(HipStr::from(tag))
    }
}

impl fmt::Display for LanguageTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;

    #[test]
    fn a_malformed_tag_does_not_deserialize() {
        for malformed in ["\"not a language\"", "\"\"", "\"en--US\""] {
            assert!(
                serde_json::from_str::<LanguageTag>(malformed).is_err(),
                "{malformed}"
            );
        }
        let tag: LanguageTag = serde_json::from_str("\"zh-Hant-HK\"").unwrap();
        assert_eq!(tag, LanguageTag::parse("zh-Hant-HK").unwrap());
        assert_eq!(serde_json::to_string(&tag).unwrap(), "\"zh-Hant-HK\"");
    }
}
