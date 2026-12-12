//! The [`ElideError`] every fallible export throws, as a real JS class.
//!
//! A `wasm_bindgen` class rather than a bare `Error`, so a caller can tell an
//! elide pipeline failure from any other with `e instanceof ElideError` and
//! branch on its [`kind`].
//!
//! [`kind`]: ElideError::kind

use elide::ErrorKind;
use elide::primitive::LanguageTag;
use serde::de::DeserializeOwned;
use tsify::{Ts, Tsify};
use wasm_bindgen::prelude::*;

/// The TypeScript type of [`ElideError::kind`]: the name of each
/// [`ErrorKind`], as the toolkit serializes it.
#[allow(
    dead_code,
    reason = "read by the custom section below, through a generated const the lint does not see"
)]
const ERROR_KIND: &str = r#"
/** The category of an `ElideError`: the toolkit's error kind, by name. */
export type ElideErrorKind =
    | "malformed_input"
    | "configuration"
    | "processing"
    | "resource_limit"
    | "capability_unavailable"
    | "recognition"
    | "redaction"
    | "sanitization"
    | "integrity"
    | "not_found"
    | "mismatch"
    | "refused"
    | "provider"
    | "transport";
"#;

/// [`ERROR_KIND`], in the published TypeScript declarations.
#[wasm_bindgen(typescript_custom_section)]
const ERROR_KIND_SECTION: &str = ERROR_KIND;

/// The error every fallible export throws, a JavaScript class with a kind.
///
/// A JavaScript `catch` receives an `ElideError` instance: `e instanceof
/// ElideError` distinguishes it from any other thrown value, and its
/// [`kind`] and [`message`] describe the failure.
///
/// [`kind`]: Self::kind
/// [`message`]: Self::message
#[wasm_bindgen]
pub struct ElideError {
    kind: ErrorKind,
    message: String,
}

#[wasm_bindgen]
impl ElideError {
    /// The failure category: the toolkit's error kind, by the name it
    /// serializes as, like `"configuration"`.
    #[wasm_bindgen(getter = kind, unchecked_return_type = "ElideErrorKind")]
    pub fn kind_name(&self) -> String {
        match serde_json::to_value(self.kind) {
            Ok(serde_json::Value::String(name)) => name,
            _ => unreachable!("an error kind serializes as its name"),
        }
    }

    /// A human-readable description of the failure.
    #[wasm_bindgen(getter)]
    pub fn message(&self) -> String {
        self.message.clone()
    }
}

impl ElideError {
    /// An error of `kind` with `message`, for a failure this crate raises itself
    /// (a bad config value, an unreadable callback result).
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// The failure category.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// A [`Configuration`] error with `message`.
    ///
    /// [`Configuration`]: ErrorKind::Configuration
    pub(crate) fn configuration(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Configuration, message)
    }
}

/// The Rust value of the JS config `value`, or a configuration error naming
/// `what` it configures.
pub(crate) fn from_js<T>(value: &Ts<T>, what: &str) -> Result<T, ElideError>
where
    T: Tsify + DeserializeOwned,
    T::JsType: Clone,
{
    value
        .to_rust()
        .map_err(|e| ElideError::configuration(format!("invalid {what}: {e}")))
}

/// The Rust value of an optional JS config `value`, its default when absent.
pub(crate) fn from_js_or_default<T>(value: Option<&Ts<T>>, what: &str) -> Result<T, ElideError>
where
    T: Tsify + DeserializeOwned + Default,
    T::JsType: Clone,
{
    value.map_or_else(|| Ok(T::default()), |value| from_js(value, what))
}

impl From<elide::Error> for ElideError {
    fn from(error: elide::Error) -> Self {
        Self {
            kind: error.kind(),
            message: error.to_string(),
        }
    }
}

/// The BCP-47 `tag`, or a configuration error naming it.
pub(crate) fn language_tag(tag: &str) -> Result<LanguageTag, ElideError> {
    tag.parse()
        .map_err(|e| ElideError::configuration(format!("invalid language tag `{tag}`: {e}")))
}

/// The BCP-47 `tags`, or a configuration error naming the first invalid one.
pub(crate) fn language_tags(tags: &[String]) -> Result<Vec<LanguageTag>, ElideError> {
    tags.iter().map(|tag| language_tag(tag)).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// The names the TypeScript type lists.
    fn declared() -> Vec<&'static str> {
        ERROR_KIND
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// Each name the TypeScript type lists is an error kind's, once.
    #[test]
    fn the_typescript_type_names_error_kinds() {
        let names = declared();
        for name in &names {
            let kind: Result<ErrorKind, _> = serde_json::from_value(name.to_string().into());
            assert!(kind.is_ok(), "`{name}` names no error kind");
        }
        assert_eq!(names.iter().collect::<HashSet<_>>().len(), names.len());
    }

    /// A kind reaches JavaScript by the name the toolkit serializes it as.
    #[test]
    fn a_kind_is_named_as_it_serializes() {
        let error = ElideError::from(elide::Error::mismatch("stale"));
        assert_eq!(error.kind(), ErrorKind::Mismatch);
        assert_eq!(error.kind_name(), "mismatch");
        assert!(declared().contains(&"mismatch"));
    }
}
