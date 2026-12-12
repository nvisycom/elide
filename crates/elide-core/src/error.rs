//! Crate-wide error type.
//!
//! Modelled on [`std::io::Error`]: a single opaque [`Error`] struct
//! pairs a coarse, matchable [`ErrorKind`] with an optional boxed cause.
//! Callers match on the kind for control flow while the underlying
//! source (a recognizer's failure, an operator's failure) travels
//! along for diagnostics without widening the public enum. New failure
//! modes can be added as kinds without breaking the struct's API.
//!
//! An error's message and source describe the failure, never the content
//! being processed: no document text, no detected value, no model reply.
//! Errors reach logs and callers, so content in one is a leak. Report what
//! went wrong and where (a kind, a position, a count), not what was there.

use std::fmt;

/// Type-erased, thread-safe error cause.
///
/// The boxed form a downstream recognizer or operator error is stored in
/// when attached to an [`Error`] as its underlying source.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// The error every core operation returns: an [`ErrorKind`] and optional cause.
///
/// Opaque by design: construct one with [`Error::new`] (kind + cause), a
/// constructor named for its kind ([`Error::malformed`], …), or
/// [`Error::from`] (kind only), inspect it with [`Error::kind`], and
/// recover the cause, if any, with [`Error::into_source`] or the standard
/// [`source`].
///
/// [`source`]: std::error::Error::source
pub struct Error {
    kind: ErrorKind,
    source: Option<BoxError>,
}

impl Error {
    /// Build an error of `kind` wrapping an underlying `source` cause.
    pub fn new<E>(kind: ErrorKind, source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self {
            kind,
            source: Some(source.into()),
        }
    }

    /// An [`MalformedInput`] error caused by `source`.
    ///
    /// [`MalformedInput`]: ErrorKind::MalformedInput
    pub fn malformed<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::MalformedInput, source)
    }

    /// An [`Configuration`] error caused by `source`.
    ///
    /// [`Configuration`]: ErrorKind::Configuration
    pub fn configuration<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Configuration, source)
    }

    /// An [`Processing`] error caused by `source`.
    ///
    /// [`Processing`]: ErrorKind::Processing
    pub fn processing<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Processing, source)
    }

    /// An [`ResourceLimit`] error caused by `source`.
    ///
    /// [`ResourceLimit`]: ErrorKind::ResourceLimit
    pub fn resource_limit<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::ResourceLimit, source)
    }

    /// An [`CapabilityUnavailable`] error caused by `source`.
    ///
    /// [`CapabilityUnavailable`]: ErrorKind::CapabilityUnavailable
    pub fn capability_unavailable<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::CapabilityUnavailable, source)
    }

    /// An [`Recognition`] error caused by `source`.
    ///
    /// [`Recognition`]: ErrorKind::Recognition
    pub fn recognition<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Recognition, source)
    }

    /// An [`Redaction`] error caused by `source`.
    ///
    /// [`Redaction`]: ErrorKind::Redaction
    pub fn redaction<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Redaction, source)
    }

    /// An [`Sanitization`] error caused by `source`.
    ///
    /// [`Sanitization`]: ErrorKind::Sanitization
    pub fn sanitization<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Sanitization, source)
    }

    /// A [`NotFound`] error caused by `source`.
    ///
    /// [`NotFound`]: ErrorKind::NotFound
    pub fn not_found<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::NotFound, source)
    }

    /// An [`Integrity`] error caused by `source`.
    ///
    /// [`Integrity`]: ErrorKind::Integrity
    pub fn integrity<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Integrity, source)
    }

    /// A [`Mismatch`] error caused by `source`.
    ///
    /// [`Mismatch`]: ErrorKind::Mismatch
    pub fn mismatch<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Mismatch, source)
    }

    /// A [`Refused`] error caused by `source`.
    ///
    /// [`Refused`]: ErrorKind::Refused
    pub fn refused<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Refused, source)
    }

    /// An [`Provider`] error caused by `source`.
    ///
    /// [`Provider`]: ErrorKind::Provider
    pub fn provider<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Provider, source)
    }

    /// An [`Transport`] error caused by `source`.
    ///
    /// [`Transport`]: ErrorKind::Transport
    pub fn transport<E>(source: E) -> Self
    where
        E: Into<BoxError>,
    {
        Self::new(ErrorKind::Transport, source)
    }

    /// Coarse category of this error, for control-flow matching.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Take the underlying cause, if one was attached.
    pub fn into_source(self) -> Option<BoxError> {
        self.source
    }

    /// Whether retrying the failed operation unchanged could plausibly
    /// succeed. A property of this error's [`kind`].
    ///
    /// Only transport-layer failures ([`ErrorKind::Transport`]) are treated as
    /// retryable: a network hiccup or timeout may clear on a second attempt.
    /// Every other kind is deterministic (a malformed document, a bad rule, a
    /// missing capability, or an external service that answered with an error
    /// via [`ErrorKind::Provider`]) and will fail the same way again, so a
    /// caller should surface it rather than loop.
    ///
    /// See [`ErrorKind::is_retryable`] for the per-kind classification.
    ///
    /// [`kind`]: Self::kind
    pub fn is_retryable(&self) -> bool {
        self.kind.is_retryable()
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self { kind, source: None }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.source {
            Some(source) => write!(f, "{}: {source}", self.kind),
            None => fmt::Display::fmt(&self.kind, f),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("kind", &self.kind)
            .field("source", &self.source)
            .finish()
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|s| s.as_ref() as &(dyn std::error::Error + 'static))
    }
}

/// The coarse category of an [`Error`], for matching on what went wrong.
///
/// Deliberately small and `#[non_exhaustive]`: it names the *kind* of
/// failure a caller can branch on (is the input corrupt, the config wrong,
/// a capability missing, an external service at fault?), while the boxed
/// cause carries the detail. Downstream crates convert their richer
/// errors into an [`Error`] at the trait boundary, tagging it with the
/// kind that fits.
///
/// The distinctions worth branching on:
///
/// - [`MalformedInput`] vs [`Configuration`]: bad *content* the caller fed
///   in (a corrupt file) versus a bad *rule* the caller wrote (an invalid
///   regex). One means "fix the document", the other "fix your setup".
/// - [`CapabilityUnavailable`]: the request is well-formed but the component
///   that would serve it is absent, match this to fall back or report
///   "unsupported" rather than "malformed".
/// - [`Mismatch`] vs [`MalformedInput`]: a report, artifact set, or review
///   made from something other than what it is applied to, versus bad
///   content. Nothing is corrupt: the analysis is out of date, so analyze
///   again.
/// - [`Provider`] vs [`Transport`]: an external service answered with an
///   error versus the exchange failed in transit, so the service may or may
///   not have received the request: the first is not retryable, the second
///   often is.
///
/// [`MalformedInput`]: Self::MalformedInput
/// [`Configuration`]: Self::Configuration
/// [`CapabilityUnavailable`]: Self::CapabilityUnavailable
/// [`Mismatch`]: Self::Mismatch
/// [`Provider`]: Self::Provider
/// [`Transport`]: Self::Transport
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[non_exhaustive]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The category of an error, for telling what went wrong.\n\
        \n\
        - `malformed_input` vs `configuration`: bad content fed in (a corrupt file) \
        versus a bad rule written (an invalid regex). One means \"fix the \
        document\", the other \"fix the setup\".\n\
        - `capability_unavailable`: the request is well-formed, but the component \
        that would serve it is absent: \"unsupported\", not \"malformed\".\n\
        - `provider` vs `transport`: an external service answered with an error \
        versus the exchange failed in transit, so the service may or may not have \
        received the request. The first is not retryable; the second often is.\n\
        \n\
        New kinds may be added."
    )
)]
pub enum ErrorKind {
    /// The content being processed is corrupt or unreadable: a malformed
    /// document, invalid UTF-8, an audio stream missing its track params.
    /// The caller's *input* is at fault, not their configuration.
    MalformedInput,
    /// A caller-supplied rule or configuration is invalid: a bad regex, a
    /// malformed rule file (TOML/CSV), a prompt template that won't parse,
    /// a builder missing a required field. The caller's *setup* is at
    /// fault, not the input it was run over.
    Configuration,
    /// A valid operation failed while running: an encoder rejected its input,
    /// an encrypt/decrypt step failed. Distinct from [`MalformedInput`]: the
    /// inputs were well-formed, the operation itself did not complete.
    ///
    /// [`MalformedInput`]: Self::MalformedInput
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A valid operation failed while running: an encoder rejected its input, \
            an encrypt or decrypt step failed. Unlike `malformed_input`, the inputs \
            were well-formed; the operation itself did not complete."
        )
    )]
    Processing,
    /// A configured resource bound was exceeded and the operation was refused
    /// to stay safe: a decompression bomb (a stream that expands past a size
    /// cap), an input too large to process, a recursion or iteration limit hit.
    /// Distinct from [`MalformedInput`]: the input is well-formed, it is the
    /// scale that is refused, so a caller can treat "too large" (a safety trip)
    /// differently from "corrupt".
    ///
    /// [`MalformedInput`]: Self::MalformedInput
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A configured resource bound was exceeded, and the operation was refused \
            to preserve safety: a decompression bomb, an input too large to process, a \
            recursion or iteration limit hit. Unlike `malformed_input`, the input is \
            well-formed; its scale is what is refused."
        )
    )]
    ResourceLimit,
    /// A requested capability is not wired up: no codec registered for a
    /// format, no backend for a modality, no handler for a container part.
    /// Distinct from [`Configuration`]: the request is well-formed, but the
    /// component that would serve it is absent (a feature left unbuilt, a
    /// slot never configured), so a caller can match this to fall back or
    /// report "unsupported" rather than "misconfigured".
    ///
    /// [`Configuration`]: Self::Configuration
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A requested capability is not available: no codec for a format, no \
            backend for a modality, no handler for a container part. Unlike \
            `configuration`, the request is well-formed, but the component that \
            would serve it is absent, so this reads as \"unsupported\" rather than \
            \"misconfigured\"."
        )
    )]
    CapabilityUnavailable,
    /// A recognizer failed while inspecting content.
    Recognition,
    /// A redaction operator failed while transforming content.
    Redaction,
    /// An encoded document failed its hidden-content check and was refused
    /// rather than returned: it still carries content decode strips (metadata,
    /// comments, scripts), structure its format does not recognize, or a
    /// dangling internal reference. Distinct from [`Processing`]: the encode
    /// completed, but its output is not safe to ship.
    ///
    /// [`Processing`]: Self::Processing
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "An encoded document failed its hidden-content check and was refused \
            rather than returned: it still carries content decoding strips \
            (metadata, comments, scripts), structure its format does not recognize, \
            or a dangling internal reference. Unlike `processing`, the encode \
            completed, but its output is not safe to ship."
        )
    )]
    Sanitization,
    /// A tamper-evident structure failed verification: an entity's audit
    /// trail (an [`AuditLog`]) no longer matches its recorded hashes, so it
    /// was edited, reordered, or truncated after the fact. Distinct from
    /// [`MalformedInput`]: the structure is well-formed, but its integrity
    /// guarantee is broken.
    ///
    /// [`AuditLog`]: crate::audit::AuditLog
    /// [`MalformedInput`]: Self::MalformedInput
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A tamper-evident structure failed verification: an entity's audit trail \
            no longer matches its recorded hashes, so it was edited, reordered, or \
            truncated after the fact. Unlike `malformed_input`, the structure is \
            well-formed, but its integrity is broken."
        )
    )]
    Integrity,
    /// Something the caller addressed is not there: a part a report does not
    /// hold, or holds as another modality. Distinct from [`MalformedInput`]:
    /// nothing is corrupt, the caller asked for what does not exist.
    ///
    /// [`MalformedInput`]: Self::MalformedInput
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "Something addressed is not there: a part a report does not hold, or \
            holds as another modality. Unlike `malformed_input`, nothing is corrupt; \
            what was asked for does not exist."
        )
    )]
    NotFound,
    /// What the caller applied was made from something other than what it
    /// is applied to: a report or artifact set made from another document
    /// (other bytes, or the same bytes under another policy), or a review made
    /// against another report or an earlier version of this one. Distinct
    /// from [`MalformedInput`]: the input is fine, the analysis is out of
    /// date, so it is made again from what is there now.
    ///
    /// [`MalformedInput`]: Self::MalformedInput
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "What was applied was made from something other than what it is \
            applied to: a report or artifact set made from another document, or a review \
            made against another report or an earlier version of this one. Unlike \
            `malformed_input`, the input is fine; the analysis is out of date."
        )
    )]
    Mismatch,
    /// A policy the caller configured refused the request: a review edit that
    /// narrows a protected label, or lacks the actor or reason the review
    /// policy requires. Distinct from [`Configuration`]: the setup is valid,
    /// and it is what it allows that turned the request down.
    ///
    /// [`Configuration`]: Self::Configuration
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "A configured policy refused the request: a review edit that narrows a \
            protected label, or lacks the actor or reason the review policy \
            requires. Unlike `configuration`, the setup is valid; it is what it \
            allows that turned the request down."
        )
    )]
    Refused,
    /// An external provider (an LLM service, a hosted model) returned an
    /// error response.
    Provider,
    /// A transport-layer failure reaching an external service (HTTP,
    /// network, timeout).
    Transport,
}

impl ErrorKind {
    /// Stable, human-readable description of the kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MalformedInput => "input is malformed",
            Self::Configuration => "configuration is invalid",
            Self::Processing => "processing failed",
            Self::ResourceLimit => "resource limit exceeded",
            Self::CapabilityUnavailable => "required capability is unavailable",
            Self::Recognition => "recognition failed",
            Self::Redaction => "redaction failed",
            Self::Sanitization => "output failed its hidden-content check",
            Self::Integrity => "integrity verification failed",
            Self::NotFound => "not found",
            Self::Mismatch => "made from something other than its target",
            Self::Refused => "refused by policy",
            Self::Provider => "provider returned an error",
            Self::Transport => "transport failure",
        }
    }

    /// Whether a failure of this kind could succeed if retried unchanged.
    ///
    /// Only [`Transport`] is retryable: a network failure or
    /// timeout may be transient. Every other kind is deterministic: the same
    /// input, rule, or absent capability fails identically on a retry, and a
    /// [`Provider`] that answered with an error is reporting a
    /// decision, not a transient fault. The `match` is exhaustive so a new
    /// kind must state its retryability rather than default silently.
    ///
    /// [`Transport`]: Self::Transport
    /// [`Provider`]: Self::Provider
    pub const fn is_retryable(self) -> bool {
        match self {
            Self::Transport => true,
            Self::MalformedInput
            | Self::Configuration
            | Self::Processing
            | Self::ResourceLimit
            | Self::CapabilityUnavailable
            | Self::Recognition
            | Self::Redaction
            | Self::Sanitization
            | Self::Integrity
            | Self::NotFound
            | Self::Mismatch
            | Self::Refused
            | Self::Provider => false,
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The result of a core operation, failing with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_transport_is_retryable() {
        assert!(ErrorKind::Transport.is_retryable());
        for kind in [
            ErrorKind::MalformedInput,
            ErrorKind::Configuration,
            ErrorKind::Processing,
            ErrorKind::ResourceLimit,
            ErrorKind::CapabilityUnavailable,
            ErrorKind::Recognition,
            ErrorKind::Redaction,
            ErrorKind::Sanitization,
            ErrorKind::Integrity,
            ErrorKind::NotFound,
            ErrorKind::Mismatch,
            ErrorKind::Refused,
            ErrorKind::Provider,
        ] {
            assert!(!kind.is_retryable(), "{kind} should not be retryable");
        }
    }

    #[test]
    fn error_retryability_follows_its_kind() {
        assert!(Error::from(ErrorKind::Transport).is_retryable());
        assert!(!Error::from(ErrorKind::Provider).is_retryable());
    }
}
