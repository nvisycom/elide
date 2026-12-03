//! [`FieldRole`]: what a header field is, by its name, which decides whether
//! it is read for detection, kept as structure, kept or stripped as metadata,
//! or always stripped.

use std::sync::LazyLock;

use elide_core::entity::{Label, builtins};
use elide_core::redaction::HiddenContent;

/// The shape of a field read for detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// An address list: each mailbox's display name and address, and each
    /// group's name.
    Addresses,
    /// A message identifier (a part's `Content-ID`): read as the address it
    /// is written as, and written back as an identifier.
    Identifier,
    /// Unstructured text (a subject), or a metadata field's whole value.
    Text,
    /// A MIME type or disposition, whose `name` and `filename` parameters are
    /// read.
    Mime,
}

/// What a header field is.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FieldRole {
    /// Visible content, read for detection in its `Shape`.
    Content(Shape),
    /// Structure a reader needs, carrying no text of its own to read but
    /// the comments it may hold.
    Structure,
    /// Metadata the policy chooses for: stripped by default, else kept and
    /// read in its `shape` as a field labelled `label`.
    Metadata {
        /// What it is hidden content of.
        content: HiddenContent,
        /// The label its items are flagged with.
        label: &'static LazyLock<Label>,
        /// How it is read.
        shape: Shape,
    },
    /// Hidden content no policy keeps.
    Hidden(HiddenContent),
}

impl FieldRole {
    /// The role of the field `name` (compared case-insensitively), of a part
    /// that is `related` if it sits in a `multipart/related`. A field no
    /// reader displays and none of these name is application data, stripped.
    pub(crate) fn of(name: &str, related: bool) -> Self {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "from" | "sender" | "reply-to" | "to" | "cc" | "bcc" | "resent-from"
            | "resent-sender" | "resent-to" | "resent-cc" | "resent-bcc" => {
                Self::Content(Shape::Addresses)
            }
            // A part's `Content-ID` is the target of the `cid:` links that
            // place it, and is often built from an address or a host, so it
            // is read: redacting it leaves its part an attachment. It is read
            // as the address it is written as (`<id-left@id-right>`), so a
            // redaction leaves it an identifier, a stand-in where it would not
            // be one.
            "content-id" => Self::Content(Shape::Identifier),
            "subject" | "comments" | "keywords" | "content-description" => {
                Self::Content(Shape::Text)
            }
            // In a `multipart/related`, a part's `Content-Location` is,
            // like a `Content-ID`, what the HTML beside it places it by, so
            // it is read as its `Content-ID` is. Anywhere else it only links
            // out, and is stripped below.
            "content-location" if related => Self::Content(Shape::Text),
            "content-type" | "content-disposition" => Self::Content(Shape::Mime),
            "date"
            | "resent-date"
            | "mime-version"
            | "content-transfer-encoding"
            | "content-language" => Self::Structure,
            "received"
            | "x-received"
            | "authentication-results"
            | "received-spf"
            | "x-originating-ip"
            | "x-sender-ip" => Self::Metadata {
                content: HiddenContent::Routing,
                label: &builtins::UNRESOLVED,
                shape: Shape::Text,
            },
            // Addresses, which a redaction must leave addresses: an empty
            // reverse path (`<>`) holds none.
            "return-path" | "delivered-to" | "x-original-to" | "envelope-to" => Self::Metadata {
                content: HiddenContent::Routing,
                label: &builtins::EMAIL_ADDRESS,
                shape: Shape::Addresses,
            },
            "x-mailer" | "user-agent" => Self::Metadata {
                content: HiddenContent::Properties,
                label: &builtins::PRODUCT,
                shape: Shape::Text,
            },
            "organization" => Self::Metadata {
                content: HiddenContent::Properties,
                label: &builtins::ORGANIZATION_NAME,
                shape: Shape::Text,
            },
            "message-id" | "in-reply-to" | "references" | "resent-message-id" | "thread-index" => {
                Self::Hidden(HiddenContent::DocumentId)
            }
            "dkim-signature"
            | "domainkey-signature"
            | "arc-seal"
            | "arc-message-signature"
            | "arc-authentication-results"
            | "x-google-dkim-signature" => Self::Hidden(HiddenContent::Signature),
            "disposition-notification-to"
            | "return-receipt-to"
            | "content-location"
            | "list-unsubscribe"
            | "list-subscribe"
            | "list-post"
            | "list-help"
            | "list-archive"
            | "list-owner" => Self::Hidden(HiddenContent::Link),
            // A copy of the subject a reader never shows.
            "thread-topic" => Self::Hidden(HiddenContent::Undisplayed),
            _ => Self::Hidden(HiddenContent::ApplicationData),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_compare_case_insensitively() {
        assert!(matches!(
            FieldRole::of("SUBJECT", false),
            FieldRole::Content(Shape::Text)
        ));
        assert!(matches!(
            FieldRole::of("To", false),
            FieldRole::Content(Shape::Addresses)
        ));
    }

    #[test]
    fn a_content_id_is_read() {
        assert!(matches!(
            FieldRole::of("Content-ID", false),
            FieldRole::Content(Shape::Identifier)
        ));
    }

    #[test]
    fn a_content_location_is_read_only_where_related_parts_resolve_it() {
        assert!(matches!(
            FieldRole::of("Content-Location", true),
            FieldRole::Content(Shape::Text)
        ));
        assert!(matches!(
            FieldRole::of("Content-Location", false),
            FieldRole::Hidden(HiddenContent::Link)
        ));
    }

    #[test]
    fn an_unknown_field_is_stripped() {
        assert!(matches!(
            FieldRole::of("X-MS-Exchange-Organization-AuthAs", false),
            FieldRole::Hidden(HiddenContent::ApplicationData)
        ));
    }

    #[test]
    fn the_transport_trace_is_routing_metadata() {
        assert!(matches!(
            FieldRole::of("Received", false),
            FieldRole::Metadata {
                content: HiddenContent::Routing,
                shape: Shape::Text,
                ..
            }
        ));
    }
}
