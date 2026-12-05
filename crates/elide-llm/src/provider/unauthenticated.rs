//! LLM providers that do not require an API key.

use rig::providers::ollama::{Ollama, OllamaConfig};
use rig_reqwest::ReqwestMiddlewareClient;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A provider that needs no API key, such as a local Ollama server.
///
/// A field it does not have is refused, so a misspelled key is an error
/// rather than a setting silently left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnauthenticatedProvider {
    /// Model name (e.g. `llama3.1:8b`).
    pub model: String,
    /// Optional base URL override. `None` uses the provider's default
    /// (Ollama: `http://localhost:11434`).
    #[schemars(
        description = "Base URL override. Absent or `null` uses the provider's default (Ollama: \
            `http://localhost:11434`)."
    )]
    pub base_url: Option<String>,
}

impl UnauthenticatedProvider {
    /// Build an Ollama client sending through `http`.
    pub(crate) fn ollama_client(&self, http: ReqwestMiddlewareClient) -> Ollama {
        let mut config = OllamaConfig::new();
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
        let provider: UnauthenticatedProvider =
            serde_json::from_str(r#"{"model":"llama3.1:8b"}"#).unwrap();
        assert_eq!(provider.base_url, None);
        let typo = r#"{"model":"llama3.1:8b","base_uri":"http://localhost:11434"}"#;
        let error = serde_json::from_str::<UnauthenticatedProvider>(typo).unwrap_err();
        assert!(error.to_string().contains("base_uri"), "{error}");
    }
}
