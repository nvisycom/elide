//! [`Dictionary`]: literal-term detection rule.

mod compiled;
mod term;

use derive_builder::{Builder, UninitializedFieldError};
use elide_core::entity::LabelRef;
use elide_core::primitive::{Confidence, CountryCode, LanguageTag};
use elide_core::{Error, Result};
use serde::Deserialize;

pub(crate) use self::compiled::{CompiledDictionary, DictionaryTerms, TermOwner};
pub use self::term::Term;
use crate::context::RuleContext;

/// The confidence a [`Dictionary`]'s matches get: uniform, or per column.
///
/// Either every term gets the same score ([`Uniform`]), or scores
/// vary by CSV source column ([`PerColumn`]). The untagged serde
/// representation accepts a bare number for the uniform case and
/// an array for the per-column case:
///
/// ```toml
/// score = 0.9              # Uniform
/// score = [0.85, 0.30]     # PerColumn
/// ```
///
/// [`Uniform`]: Scoring::Uniform
/// [`PerColumn`]: Scoring::PerColumn
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Scoring {
    /// One confidence stamped on every match, the common case.
    Uniform(Confidence),
    /// Per-column confidence vector. Entry `i` is the score for
    /// terms loaded from CSV column `i`. A term from a column past
    /// the end of this vector causes a recognizer-build error, so
    /// callers must declare one score per source column.
    PerColumn(Vec<Confidence>),
}

impl Scoring {
    /// Return `Ok(())` when the policy can resolve a score for at
    /// least one input.
    ///
    /// [`PerColumn`] with an empty vector can never resolve and is
    /// rejected here; the recognizer surfaces the error at build
    /// time.
    ///
    /// # Errors
    ///
    /// Returns a human-readable reason when the policy is invalid.
    ///
    /// [`PerColumn`]: Self::PerColumn
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Uniform(_) => Ok(()),
            Self::PerColumn(scores) if scores.is_empty() => {
                Err("PerColumn scoring with no scores can never resolve")
            }
            Self::PerColumn(_) => Ok(()),
        }
    }

    /// Resolve a score for the given source `column`.
    ///
    /// [`Uniform`] ignores `column` and always returns its score;
    /// [`PerColumn`] returns the entry at `column`, or `None` when
    /// `column` is `None` or out of range. Callers decide the
    /// fall-back policy (per-term override, hard error, …).
    ///
    /// [`Uniform`]: Self::Uniform
    /// [`PerColumn`]: Self::PerColumn
    #[must_use]
    pub fn get(&self, column: Option<u16>) -> Option<Confidence> {
        match self {
            Self::Uniform(s) => Some(*s),
            Self::PerColumn(scores) => column.and_then(|c| scores.get(c as usize).copied()),
        }
    }
}

impl Default for Scoring {
    fn default() -> Self {
        Self::Uniform(Confidence::MAX)
    }
}

/// A detection rule that matches a list of literal terms, like nationalities.
///
/// Scans for a fixed list of literals using a shared Aho-Corasick
/// automaton. Unlike [`Pattern`], a dictionary has no regex engine,
/// no validator, and a [`Scoring`] policy shared across its terms.
///
/// # Examples
///
/// ```
/// use elide_core::entity::builtins;
/// use elide_pattern::{Dictionary, Term};
///
/// let dictionary = Dictionary::builder()
///     .with_name("nationalities")
///     .with_labels(vec![builtins::NATIONALITY.to_ref()])
///     .with_terms(vec![
///         Term::new("German"),
///         Term::new("French"),
///         Term::new("Italian"),
///     ])
///     .build()
///     .expect("nationalities dictionary builds");
/// ```
///
/// [`Pattern`]: crate::Pattern
#[derive(Debug, Clone, PartialEq, Builder, Deserialize)]
#[builder(
    name = "DictionaryBuilder",
    pattern = "owned",
    setter(into, strip_option, prefix = "with"),
    build_fn(private, name = "try_build", error = "UninitializedFieldError")
)]
#[builder_struct_attr(
    doc = "A chainable [`Dictionary`] builder, whose `build` checks the required fields."
)]
#[builder_struct_attr(doc = "")]
#[serde(deny_unknown_fields)]
pub struct Dictionary {
    /// Human-readable identifier surfaced in trail provenance
    /// (e.g. `"nationalities"`).
    pub name: String,
    /// Candidate entity labels, most-specific first. The recognizer emits the
    /// first candidate the request catalog declares; a single-candidate
    /// dictionary carries a one-element list.
    pub labels: Vec<LabelRef>,
    /// The literal terms to scan for, as one shared Aho-Corasick automaton.
    ///
    /// Compiled into the automaton at recognizer-build time.
    pub terms: Vec<Term>,
    /// Confidence policy resolved against each term at
    /// recognizer-build time. Defaults to [`Scoring::Uniform`]
    /// with [`Confidence::MAX`].
    #[builder(default)]
    #[serde(default, rename = "score")]
    pub scoring: Scoring,
    /// Evidence near a match that raises its confidence: keywords, in any
    /// language or per language, and an anchor label.
    #[builder(default)]
    #[serde(default)]
    pub context: RuleContext,
    /// BCP-47 language tags the dictionary applies to. Empty means
    /// "any language"; otherwise the recognizer skips the dictionary when
    /// the caller asserts languages and none is in the list. A detected
    /// language never skips it.
    #[builder(default)]
    #[serde(default)]
    pub languages: Vec<LanguageTag>,
    /// ISO 3166-1 alpha-2 country codes the dictionary applies
    /// to. Empty means "any country", the dictionary fires
    /// regardless of the per-call jurisdiction hint.
    #[builder(default)]
    #[serde(default)]
    pub countries: Vec<CountryCode>,
    /// Require word-boundary surroundings on every match.
    ///
    /// With the default of `true`, the term `"am"` matches the
    /// word `"am"` but not the `"am"` inside `"example"`. Word
    /// characters are Unicode alphanumerics and `_`. Set to
    /// `false` to allow substring matches (e.g. scanning for
    /// embedded credentials).
    #[builder(default = "true")]
    #[serde(default = "default_word_boundary")]
    pub word_boundary: bool,
}

fn default_word_boundary() -> bool {
    true
}

impl DictionaryBuilder {
    /// Build the dictionary.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Configuration`] if
    /// `name`, `labels`, or `terms` is unset.
    ///
    /// [`ErrorKind::Configuration`]: elide_core::ErrorKind::Configuration
    pub fn build(self) -> Result<Dictionary> {
        self.try_build().map_err(Error::configuration)
    }
}

impl Dictionary {
    /// Start a chainable builder.
    ///
    /// Required fields: `name`, `labels`, `terms`.
    #[must_use]
    pub fn builder() -> DictionaryBuilder {
        DictionaryBuilder::default()
    }

    /// Parse a self-contained dictionary from a TOML source.
    ///
    /// The TOML must include a `terms` field; for metadata-only
    /// TOML paired with a separate term source, use
    /// [`metadata_from_toml`] instead.
    ///
    /// # Errors
    ///
    /// Returns a validation error when the TOML is malformed or
    /// missing required fields.
    ///
    /// [`metadata_from_toml`]: Self::metadata_from_toml
    pub fn from_toml(raw: &str) -> Result<Self> {
        toml::from_str(raw).map_err(|e| Error::configuration(format!("dictionary TOML: {e}")))
    }

    /// Parse dictionary metadata from a sidecar TOML source.
    ///
    /// The returned [`DictionaryBuilder`] is seeded with every
    /// field except `terms`; callers chain [`with_terms`] (e.g.
    /// loaded from a paired CSV/TXT) before [`build`].
    ///
    /// # Errors
    ///
    /// Returns a validation error when the TOML is malformed or
    /// missing required metadata fields.
    ///
    /// [`with_terms`]: DictionaryBuilder::with_terms
    /// [`build`]: DictionaryBuilder::build
    pub fn metadata_from_toml(raw: &str) -> Result<DictionaryBuilder> {
        Ok(Self::parse_metadata(raw)?.0)
    }

    /// Build a dictionary from a sidecar metadata TOML paired with a CSV term
    /// source, honoring the metadata's `has_headers` flag.
    ///
    /// This is the composed form of [`metadata_from_toml`] +
    /// [`Term::from_csv_with_headers`] + [`with_terms`]: when the sidecar sets
    /// `has_headers = true`, the CSV's first row is skipped so its column
    /// headers are not indexed as terms. The returned builder still needs
    /// [`build`] (so a caller can layer on further overrides first).
    ///
    /// # Errors
    ///
    /// Returns a validation error when either source is malformed.
    ///
    /// [`metadata_from_toml`]: Self::metadata_from_toml
    /// [`Term::from_csv_with_headers`]: crate::Term::from_csv_with_headers
    /// [`with_terms`]: DictionaryBuilder::with_terms
    /// [`build`]: DictionaryBuilder::build
    pub fn metadata_with_csv(metadata_toml: &str, csv: &str) -> Result<DictionaryBuilder> {
        let (builder, has_headers) = Self::parse_metadata(metadata_toml)?;
        let terms = Term::from_csv_with_headers(csv, has_headers)?;
        Ok(builder.with_terms(terms))
    }

    /// Parse the sidecar metadata into a seeded builder and its `has_headers`
    /// flag (which is a term-loading concern, not a `Dictionary` field).
    fn parse_metadata(raw: &str) -> Result<(DictionaryBuilder, bool)> {
        let metadata: DictionaryMetadata = toml::from_str(raw)
            .map_err(|e| Error::configuration(format!("dictionary metadata TOML: {e}")))?;
        let mut builder = Dictionary::builder()
            .with_name(metadata.name)
            .with_labels(metadata.labels);
        if let Some(scoring) = metadata.score {
            builder = builder.with_scoring(scoring);
        }
        if let Some(context) = metadata.context {
            builder = builder.with_context(context);
        }
        if let Some(wb) = metadata.word_boundary {
            builder = builder.with_word_boundary(wb);
        }
        if let Some(languages) = metadata.languages {
            builder = builder.with_languages(languages);
        }
        if let Some(countries) = metadata.countries {
            builder = builder.with_countries(countries);
        }
        Ok((builder, metadata.has_headers))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DictionaryMetadata {
    name: String,
    labels: Vec<LabelRef>,
    #[serde(default)]
    score: Option<Scoring>,
    #[serde(default)]
    context: Option<RuleContext>,
    #[serde(default)]
    word_boundary: Option<bool>,
    #[serde(default)]
    languages: Option<Vec<LanguageTag>>,
    #[serde(default)]
    countries: Option<Vec<CountryCode>>,
    /// Whether a paired CSV term source carries a header row to skip.
    /// Defaults to `false` so headerless built-in sources are unaffected;
    /// honored by [`Dictionary::metadata_with_csv`].
    #[serde(default)]
    has_headers: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    const META_HEADERS: &str = r#"
name = "widgets"
labels = ["PRODUCT"]
has_headers = true
"#;

    const META_NO_HEADERS: &str = r#"
name = "widgets"
labels = ["PRODUCT"]
"#;

    const CSV: &str = "code,alias\nWIDGET,wdg\n";

    #[test]
    fn metadata_with_csv_skips_header_when_declared() {
        let dict = Dictionary::metadata_with_csv(META_HEADERS, CSV)
            .unwrap()
            .build()
            .unwrap();
        let words: Vec<&str> = dict.terms.iter().map(|t| t.term.as_str()).collect();
        assert!(!words.contains(&"code"), "header leaked as term: {words:?}");
        assert!(!words.contains(&"alias"));
        assert!(words.contains(&"WIDGET"));
        assert!(words.contains(&"wdg"));
    }

    #[test]
    fn metadata_rejects_an_unknown_field() {
        let typo = "name = \"widgets\"\nlabels = [\"PRODUCT\"]\nlangauges = [\"en\"]\n";
        assert!(Dictionary::metadata_from_toml(typo).is_err());
    }

    #[test]
    fn from_toml_rejects_an_unknown_term_field() {
        let typo = r#"
name = "widgets"
labels = ["PRODUCT"]
terms = [{ term = "WIDGET", scroe = 0.5 }]
"#;
        assert!(Dictionary::from_toml(typo).is_err());
    }

    #[test]
    fn metadata_with_csv_keeps_first_row_by_default() {
        let dict = Dictionary::metadata_with_csv(META_NO_HEADERS, CSV)
            .unwrap()
            .build()
            .unwrap();
        let words: Vec<&str> = dict.terms.iter().map(|t| t.term.as_str()).collect();
        // No header flag: the first row is data, as for the shipped headerless
        // dictionaries.
        assert!(words.contains(&"code"));
        assert!(words.contains(&"WIDGET"));
    }
}
