//! [`Token`] and the [`Tokens`] collection: text's enrichment artifact.
//!
//! A [`Token`] is one lexical unit: its surface text, its lemma (== `text` when
//! the producer has no lemmatizer), the byte range it occupies in the source
//! text, and two precomputed predicates a context enhancer reads (`is_stop`,
//! `is_punct`). [`Tokens`] is the owning `Vec<Token>` newtype, the [`Text`]
//! modality's [`Artifact`], produced by a tokenizing enricher and read by the
//! recognizers/enhancer that want lemma-aware keyword matching.
//!
//! The shape is intentionally minimal. POS tags, morphology, and dependency
//! trees are not part of the surface; they get added as fields when a
//! downstream consumer needs them. `text == lemma`, `is_stop == false`, and
//! `is_punct == false` are the defaults for a tokenizer-only engine.
//!
//! [`Text`]: super::Text
//! [`Artifact`]: crate::modality::Modality::Artifact

use std::ops::Range;
use std::{slice, vec};

use hipstr::HipStr;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::audit::AuditHash;
use crate::modality::ModalityArtifact;

/// One token an upstream tokenizer produced: its text, lemma, span, and flags.
///
/// `lemma` falls back to `text` when the producer has no lemmatizer, so callers
/// that want lemma-aware matching can read `token.lemma` uniformly without
/// checking which engine produced the artifact.
#[derive(Debug, Clone, PartialEq, Eq, AuditHash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Token {
    /// Surface form as it appears in the source text.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub text: HipStr<'static>,
    /// Lemma when the producer emitted one; otherwise == [`text`].
    ///
    /// [`text`]: Self::text
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub lemma: HipStr<'static>,
    /// Byte range this token occupies in the source text. Use this to map back
    /// to substrings of the original input.
    #[cfg_attr(feature = "schema", schemars(with = "Range<usize>"))]
    pub offset: Range<usize>,
    /// Producer-asserted stopword flag (e.g. "the", "a", "of" for English).
    /// Producers without a stopword list set this to `false`.
    pub is_stop: bool,
    /// Producer-asserted punctuation flag.
    pub is_punct: bool,
}

impl Token {
    /// Construct a token with the surface form mirrored into `lemma`. Use this
    /// from tokenizer-only producers.
    pub fn from_text(text: impl Into<HipStr<'static>>, offset: Range<usize>) -> Self {
        let text = text.into();
        Self {
            lemma: text.clone(),
            text,
            offset,
            is_stop: false,
            is_punct: false,
        }
    }

    /// Override the lemma.
    #[must_use]
    pub fn with_lemma(mut self, lemma: impl Into<HipStr<'static>>) -> Self {
        self.lemma = lemma.into();
        self
    }

    /// Override the stopword flag.
    #[must_use]
    pub fn with_is_stop(mut self, is_stop: bool) -> Self {
        self.is_stop = is_stop;
        self
    }

    /// Override the punctuation flag.
    #[must_use]
    pub fn with_is_punct(mut self, is_punct: bool) -> Self {
        self.is_punct = is_punct;
        self
    }
}

/// An owned token sequence, the [`Text`] modality's artifact.
///
/// A tokenizing enricher produces it, and a context enhancer reads it.
///
/// Tokens are sorted by `offset.start` (producers should emit them in order;
/// consumer-side code assumes this). A context enhancer borrows the underlying
/// slice via [`as_slice`] and walks it by count when scoring an entity's
/// neighbourhood. Empty ([`Default`]) until a tokenizing enricher fills it; the
/// enhancer then tokenizes on demand instead.
///
/// [`Text`]: super::Text
/// [`as_slice`]: Tokens::as_slice
#[derive(Debug, Clone, Default, PartialEq, Eq, AuditHash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The tokens of a text, the text modality's artifact: what a tokenizing \
        enricher produced, sorted by start offset. Empty until one runs."
    )
)]
pub struct Tokens(Vec<Token>);

impl ModalityArtifact for Tokens {}

impl Tokens {
    /// Construct from an owned vector. The caller is responsible for ensuring
    /// tokens are sorted by `offset.start`.
    #[must_use]
    pub fn new(tokens: Vec<Token>) -> Self {
        Self(tokens)
    }

    /// Borrow the underlying slice.
    #[must_use]
    pub fn as_slice(&self) -> &[Token] {
        &self.0
    }

    /// Number of tokens.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the sequence is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate tokens in source order.
    pub fn iter(&self) -> slice::Iter<'_, Token> {
        self.0.iter()
    }
}

impl FromIterator<Token> for Tokens {
    fn from_iter<I: IntoIterator<Item = Token>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl IntoIterator for Tokens {
    type IntoIter = vec::IntoIter<Token>;
    type Item = Token;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
