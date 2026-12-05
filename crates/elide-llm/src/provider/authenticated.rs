//! LLM providers that require an API key.

use std::fmt;

#[cfg(feature = "anthropic-claude")]
use rig::providers::anthropic::{Anthropic, AnthropicConfig};
#[cfg(feature = "google-gemini")]
use rig::providers::gemini::{Gemini, GeminiConfig};
#[cfg(feature = "openai-gpt")]
use rig::providers::openai::{OpenAI, OpenAIConfig};
#[cfg(any(
    feature = "openai-gpt",
    feature = "anthropic-claude",
    feature = "google-gemini"
))]
use rig_reqwest::ReqwestMiddlewareClient;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Provider that requires an API key (OpenAI, Anthropic, Gemini).
///
/// Connection parameters used by the [`RigBackend`]. A field it does not
/// have is refused, so a misspelled key is an error rather than a setting
/// silently left out.
///
/// [`RigBackend`]: crate::backend::RigBackend
#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    description = "An LLM provider that requires an API key (OpenAI, Anthropic, Gemini). An \
        unknown field is refused, so a misspelled key is an error rather than a \
        setting silently left out."
)]
pub struct AuthenticatedProvider {
    /// API key for the provider, wiped from memory on drop.
    #[schemars(with = "String")]
    pub api_key: Zeroizing<String>,
    /// Model name (e.g. `gpt-4o`, `claude-3-5-sonnet-20241022`).
    pub model: String,
    /// Optional base URL override. `None` uses the provider's default.
    #[schemars(description = "Base URL override. Absent or `null` uses the provider's default.")]
    pub base_url: Option<String>,
}

impl fmt::Debug for AuthenticatedProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthenticatedProvider")
            .field("api_key", &"***")
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl AuthenticatedProvider {
    /// Build an OpenAI client sending through `http`.
    #[cfg(feature = "openai-gpt")]
    #[cfg_attr(docsrs, doc(cfg(feature = "openai-gpt")))]
    pub(crate) fn openai_client(&self, http: ReqwestMiddlewareClient) -> OpenAI {
        let mut config = OpenAIConfig::new(self.api_key.as_str());
        if let Some(url) = &self.base_url {
            config = config.with_base_url(url);
        }
        config.connect(http)
    }

    /// Build a Gemini client sending through `http`.
    #[cfg(feature = "google-gemini")]
    #[cfg_attr(docsrs, doc(cfg(feature = "google-gemini")))]
    pub(crate) fn gemini_client(&self, http: ReqwestMiddlewareClient) -> Gemini {
        let mut config = GeminiConfig::new(self.api_key.as_str());
        if let Some(url) = &self.base_url {
            config = config.with_base_url(url);
        }
        config.connect(http)
    }

    /// Build an Anthropic client sending through `http`.
    #[cfg(feature = "anthropic-claude")]
    #[cfg_attr(docsrs, doc(cfg(feature = "anthropic-claude")))]
    pub(crate) fn anthropic_client(&self, http: ReqwestMiddlewareClient) -> Anthropic {
        let mut config = AnthropicConfig::new(self.api_key.as_str());
        if let Some(url) = &self.base_url {
            config = config.with_base_url(url);
        }
        config.connect(http)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_field_is_refused() {
        let provider: AuthenticatedProvider =
            serde_json::from_str(r#"{"api_key":"k","model":"gpt-4o"}"#).unwrap();
        assert_eq!(provider.base_url, None);
        let typo = r#"{"api_key":"k","model":"gpt-4o","modalitiez":["text"]}"#;
        let error = serde_json::from_str::<AuthenticatedProvider>(typo).unwrap_err();
        assert!(error.to_string().contains("modalitiez"), "{error}");
    }
}
