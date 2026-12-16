//! What a document's content is, and what a caller wants done with what a
//! reader never sees.
//!
//! - [`ContentKind`]: what a piece of content is (`body`, `properties`,
//!   `comment`, `script`, ...), named by what it is, never by the format that
//!   carries it, and visible or hidden.
//! - [`ContentDisposition`]: what happens to a kind: stripped, scanned, or flagged.
//! - [`HiddenContentPolicy`]: the caller's dispositions, by hidden kind.
//! - [`EffectiveContentPolicy`]: a policy resolved against what one format can surface,
//!   which is all a format ever reads.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

#[cfg(feature = "schema")]
use schemars::{Schema, SchemaGenerator, json_schema};
#[cfg(feature = "serde")]
use serde::de::Error as _;
#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize};

use crate::audit::{AuditHash, AuditHasher};
use crate::entity::LabelRef;

/// Declares a fieldless enum from one list of its variants.
///
/// Each variant has its discriminant and the name it serializes as, which
/// `ALL`, `name`, `Display`, and a reserved `label` after `$prefix` read.
macro_rules! named_enum {
    (
        @labelled($prefix:literal)
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($(#[$doc:meta])* $variant:ident = $value:tt => $str:literal,)*
        }
    ) => {
        $(#[$meta])*
        pub enum $name {
            $($(#[$doc])* $variant = $value,)*
        }

        impl $name {
            /// Every value, in order.
            pub const ALL: [Self; [$($value),*].len()] = [$(Self::$variant),*];

            /// The name it serializes as.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $str,)*
                }
            }

            /// Its reserved label: its name after
            #[doc = concat!("`", $prefix, "`.")]
            ///
            /// It labels a flagged item its format gives no label of its own. No
            /// catalog needs to declare it: a flagged item is an entity whatever
            /// the catalog holds, and a rule names the label to treat it.
            #[must_use]
            pub const fn label(self) -> LabelRef {
                match self {
                    $(Self::$variant => LabelRef::from_static(concat!($prefix, $str)),)*
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

named_enum! {
    @labelled("hidden:")
    /// What a piece of content is.
    ///
    /// A kind names what content is, never the format that carries it: EXIF,
    /// XMP, a PDF's document information, an ID3 tag, and an HTML `<meta>` field
    /// are all [`Properties`](Self::Properties). A kind is visible, content a
    /// reader perceives and always scanned, or hidden, whose disposition the
    /// caller chooses. One instance of a kind (one property, one comment) is
    /// an item.
    // Explicit discriminants: a value is digested as its discriminant, so these
    // values are part of the hash format. Append new variants with the next value.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, AuditHash)]
    #[repr(u8)]
    #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
    #[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
    #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "What a piece of content is, named by what it is rather than the format \
            that carries it: EXIF, XMP, a PDF's document information, an ID3 tag, and an HTML \
            `<meta>` field are all `properties`. `body`, `form_field`, `navigation`, and \
            `alt_text` are visible content, always scanned; every other kind is hidden content, \
            whose disposition the caller chooses."
        )
    )]
    pub enum ContentKind {
        /// The document's main content: its text, cells, pixels, samples.
        Body = 0 => "body",
        /// A fillable field and its value.
        FormField = 1 => "form_field",
        /// Bookmarks, outlines, article threads: what a viewer shows beside the
        /// page.
        Navigation = 2 => "navigation",
        /// Text presented in place of content by assistive technology.
        AltText = 3 => "alt_text",
        /// Descriptive fields about the document: author, editor, organization,
        /// title, dates, software, device, location.
        Properties = 4 => "properties",
        /// A data store an application binds into the document: custom XML,
        /// document variables.
        CustomData = 5 => "custom_data",
        /// The path a message travelled: its relays, their addresses, and the
        /// addresses it was delivered to.
        Transport = 6 => "transport",
        /// A comment, a reply, a note, and who wrote it.
        Comment = 7 => "comment",
        /// A tracked insertion, deletion, move, or formatting change, and who
        /// made it.
        Revision = 8 => "revision",
        /// A markup drawn over the content: a highlight, a stamp, an ink drawing.
        Annotation = 9 => "annotation",
        /// Content from an earlier save that is no longer part of the document.
        PriorVersion = 10 => "prior_version",
        /// Content the document carries but never shows: a template, an element
        /// marked hidden, a layer off by default.
        Undisplayed = 11 => "undisplayed",
        /// A rendered preview of the document or one of its pages.
        Thumbnail = 12 => "thumbnail",
        /// A reference to a resource outside the document that it loads or opens.
        Link = 13 => "link",
        /// A connection that pulls data in from outside: a database query, a
        /// mail-merge source.
        DataConnection = 14 => "data_connection",
        /// Code: JavaScript, an HTML script or event handler.
        Script = 15 => "script",
        /// A macro project and the bindings that run it.
        Macro = 16 => "macro",
        /// Something the document does when opened or interacted with.
        Action = 17 => "action",
        /// An embedded interactive control or plugin.
        Control = 18 => "control",
        /// An application add-in the document loads.
        AddIn = 19 => "add_in",
        /// An identifier of the document, the file, an editing session, or a
        /// revision.
        Identifier = 20 => "identifier",
        /// A path on the author's machine.
        FilePath = 21 => "file_path",
        /// The settings of the printer the document was last printed on.
        Printer = 22 => "printer",
        /// Data an application keeps for itself.
        ApplicationData = 23 => "application_data",
        /// A digital signature, which names its signer and breaks on any edit.
        Signature = 24 => "signature",
        /// A password hash, or a user holding the file.
        Credential = 25 => "credential",
        /// An embedded file no format reads, so it cannot be redacted.
        Unreadable = 26 => "unreadable",
    }
}

impl ContentKind {
    /// The kinds that record people working on a document: comments,
    /// revisions, and annotations.
    pub const COLLABORATION: [Self; 3] = [Self::Comment, Self::Revision, Self::Annotation];
    /// The kinds that describe a document: its properties, the data stores
    /// an application binds into it, and a message's transport trace.
    pub const METADATA: [Self; 3] = [Self::Properties, Self::CustomData, Self::Transport];

    /// Whether a reader perceives content of this kind.
    #[must_use]
    pub const fn is_visible(self) -> bool {
        matches!(
            self,
            Self::Body | Self::FormField | Self::Navigation | Self::AltText
        )
    }

    /// Whether content of this kind can never be kept, whatever a policy asks.
    ///
    /// It runs, it breaks on any edit, it holds a secret, or nothing reads it,
    /// so no format surfaces it.
    #[must_use]
    pub const fn is_never_kept(self) -> bool {
        matches!(
            self,
            Self::Script
                | Self::Macro
                | Self::Action
                | Self::Control
                | Self::AddIn
                | Self::Signature
                | Self::Credential
                | Self::Unreadable
        )
    }

    /// The kind's position in [`ALL`](Self::ALL).
    const fn index(self) -> usize {
        self as usize
    }
}

/// What happens to content of one kind.
// Explicit discriminants: a value is digested as its discriminant, so these
// values are part of the hash format. Append new variants with the next value.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, AuditHash
)]
#[repr(u8)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "What happens to content of one kind. `strip` removes it at decode and \
        records it. `scan` keeps it and detects in it like visible content; a labelled item \
        whose label the catalog declares is an entity too. `flag` keeps it and makes every \
        item an entity, whatever the catalog declares."
    )
)]
pub enum ContentDisposition {
    /// Remove the content at decode, and record it.
    #[default]
    Strip = 0,
    /// Keep the content and detect in it like visible content. An item the
    /// format labels (an author field) is an entity too when the catalog
    /// declares its label.
    Scan = 1,
    /// Keep the content, and make every item an entity whatever the catalog
    /// declares, labelled by its own label or its kind's reserved label.
    /// Detection runs too.
    Flag = 2,
}

impl ContentDisposition {
    /// Whether content under this disposition is kept.
    #[must_use]
    pub const fn keeps(self) -> bool {
        !matches!(self, Self::Strip)
    }
}

/// What a caller wants done with each kind of hidden content.
///
/// A hidden kind's disposition is its own entry, else the default. Visible
/// content is not configurable: it is always scanned, so a policy holds no
/// entry for a visible kind, and one read with such an entry is refused. What
/// a format can do is another matter: [`resolve`] settles the two.
///
/// It is cheap to clone, so one policy can govern a whole document tree. Its
/// digest is what it asks for each kind, so two policies that ask the same
/// digest alike however they are written.
///
/// [`resolve`]: Self::resolve
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "PolicyEntries"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "What a caller wants done with each kind of hidden content. A hidden \
        kind's disposition is its own entry, else the default (`strip`). Visible content is \
        always scanned, so no entry names it."
    )
)]
pub struct HiddenContentPolicy(Arc<PolicyEntries>);

/// The entries of a [`HiddenContentPolicy`], as written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
struct PolicyEntries {
    /// The disposition of a hidden kind no entry names.
    default: ContentDisposition,
    /// Dispositions by hidden kind.
    #[cfg_attr(feature = "serde", serde(deserialize_with = "hidden_only"))]
    #[cfg_attr(feature = "schema", schemars(schema_with = "hidden_only_schema"))]
    kinds: BTreeMap<ContentKind, ContentDisposition>,
}

#[cfg(feature = "serde")]
impl Serialize for HiddenContentPolicy {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl From<PolicyEntries> for HiddenContentPolicy {
    fn from(entries: PolicyEntries) -> Self {
        Self(Arc::new(entries))
    }
}

/// Read the kinds of a policy's entries, refusing a visible one.
#[cfg(feature = "serde")]
fn hidden_only<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<ContentKind, ContentDisposition>, D::Error> {
    let kinds = BTreeMap::<ContentKind, ContentDisposition>::deserialize(deserializer)?;
    match kinds.keys().find(|kind| kind.is_visible()) {
        Some(kind) => Err(D::Error::custom(format!(
            "kind `{kind}` is visible content, which is always scanned"
        ))),
        None => Ok(kinds),
    }
}

/// The schema of a policy's entries: a disposition for each hidden kind, and
/// no other key.
#[cfg(feature = "schema")]
fn hidden_only_schema(generator: &mut SchemaGenerator) -> Schema {
    let disposition = generator.subschema_for::<ContentDisposition>();
    let properties: BTreeMap<_, _> = ContentKind::ALL
        .into_iter()
        .filter(|kind| !kind.is_visible())
        .map(|kind| (kind.name(), disposition.clone()))
        .collect();
    json_schema!({
        "type": "object",
        "description": "Dispositions by hidden kind.",
        "properties": properties,
        "additionalProperties": false,
    })
}

impl AuditHash for HiddenContentPolicy {
    /// What the policy asks for each kind, in [`ContentKind::ALL`] order.
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&ContentKind::ALL.map(|kind| self.disposition(kind)));
    }
}

impl HiddenContentPolicy {
    /// The policy that strips all hidden content.
    #[must_use]
    pub fn strip_all() -> Self {
        Self::default()
    }

    /// The policy scanning each of `kinds`, every other hidden kind
    /// stripped.
    ///
    /// # Panics
    ///
    /// If one of `kinds` is visible: visible content is always scanned.
    #[must_use]
    pub fn scanning(kinds: impl IntoIterator<Item = ContentKind>) -> Self {
        Self::default().with_kinds(kinds, ContentDisposition::Scan)
    }

    /// This policy with `disposition` for every hidden kind no entry names.
    #[must_use]
    pub fn with_default(mut self, disposition: ContentDisposition) -> Self {
        Arc::make_mut(&mut self.0).default = disposition;
        self
    }

    /// This policy with `kind` set to `disposition`.
    ///
    /// # Panics
    ///
    /// If `kind` is visible: visible content is always scanned.
    #[must_use]
    pub fn with_kind(mut self, kind: ContentKind, disposition: ContentDisposition) -> Self {
        assert!(!kind.is_visible(), "visible content is always scanned");
        Arc::make_mut(&mut self.0).kinds.insert(kind, disposition);
        self
    }

    /// This policy with each of `kinds` set to `disposition`.
    ///
    /// # Panics
    ///
    /// If one of `kinds` is visible: visible content is always scanned.
    #[must_use]
    pub fn with_kinds(
        self,
        kinds: impl IntoIterator<Item = ContentKind>,
        disposition: ContentDisposition,
    ) -> Self {
        kinds
            .into_iter()
            .fold(self, |policy, kind| policy.with_kind(kind, disposition))
    }

    /// The disposition this policy asks for `kind`.
    ///
    /// It is always [`Scan`] for a visible kind.
    ///
    /// [`Scan`]: ContentDisposition::Scan
    #[must_use]
    pub fn disposition(&self, kind: ContentKind) -> ContentDisposition {
        if kind.is_visible() {
            return ContentDisposition::Scan;
        }
        self.0.kinds.get(&kind).copied().unwrap_or(self.0.default)
    }

    /// This policy resolved against a format that `surfaces` the kinds it
    /// says.
    ///
    /// A kind kept by the policy but not surfaced, or never kept at all, is
    /// stripped instead. A format always surfaces its body.
    pub fn resolve(&self, surfaces: impl Fn(ContentKind) -> bool) -> EffectiveContentPolicy {
        let asked = ContentKind::ALL.map(|kind| self.disposition(kind));
        let resolved = ContentKind::ALL.map(|kind| {
            if !kind.is_never_kept() && surfaces(kind) {
                asked[kind.index()]
            } else {
                ContentDisposition::Strip
            }
        });
        let keeps_hidden = ContentKind::ALL
            .iter()
            .any(|kind| !kind.is_visible() && resolved[kind.index()].keeps());
        EffectiveContentPolicy {
            asked,
            resolved,
            keeps_hidden,
        }
    }
}

const KINDS: usize = ContentKind::ALL.len();

/// A [`HiddenContentPolicy`] resolved against what one format can surface.
///
/// It holds what the caller asked for each kind, and what the format will do.
/// A format reads only this, so no policy decision lives in a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveContentPolicy {
    asked: [ContentDisposition; KINDS],
    resolved: [ContentDisposition; KINDS],
    keeps_hidden: bool,
}

impl EffectiveContentPolicy {
    /// The policy that strips every hidden kind and scans every visible one.
    ///
    /// For a format that surfaces only visible content.
    #[must_use]
    pub fn strip_all() -> Self {
        HiddenContentPolicy::strip_all().resolve(ContentKind::is_visible)
    }

    /// What happens to `kind`.
    #[must_use]
    pub const fn disposition(&self, kind: ContentKind) -> ContentDisposition {
        self.resolved[kind.index()]
    }

    /// Whether content of `kind` is kept.
    #[must_use]
    pub const fn keeps(&self, kind: ContentKind) -> bool {
        self.disposition(kind).keeps()
    }

    /// Whether any hidden kind is kept.
    ///
    /// When none is, no stream holds hidden content to select.
    #[must_use]
    pub const fn keeps_hidden(&self) -> bool {
        self.keeps_hidden
    }

    /// What the caller asked for `kind`, before the format was considered.
    #[must_use]
    pub const fn asked(&self, kind: ContentKind) -> ContentDisposition {
        self.asked[kind.index()]
    }

    /// Who strips an item of `kind` that is stripped.
    ///
    /// The policy, when it asked to strip the kind; else the format, which
    /// cannot keep the kind or this item of it (a camera's maker note among
    /// the EXIF fields it surfaces).
    #[must_use]
    pub const fn stripped_by(&self, kind: ContentKind) -> StrippedBy {
        if self.asked(kind).keeps() {
            StrippedBy::Format
        } else {
            StrippedBy::Policy
        }
    }
}

/// Who stripped content: the policy, or the format.
// Explicit discriminants: a value is digested as its discriminant, so these
// values are part of the hash format. Append new variants with the next value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, AuditHash)]
#[repr(u8)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "Who stripped content: the policy, which asked for it (`policy`), or the \
        format, which could not keep what the policy asked (`format`): the kind, or an item of \
        a kind it keeps."
    )
)]
pub enum StrippedBy {
    /// The policy, which asked for it.
    Policy = 0,
    /// The format, which cannot surface what the policy asked to keep: the
    /// kind, or this item of a kind it keeps (a camera's maker note among
    /// the EXIF fields it surfaces).
    Format = 1,
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "schema")]
    use serde_json::Value;

    use super::*;

    #[cfg(feature = "serde")]
    #[test]
    fn names_are_what_they_serialize_as() {
        for kind in ContentKind::ALL {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.name());
        }
    }

    #[test]
    fn all_lists_every_class_at_its_index() {
        for (index, kind) in ContentKind::ALL.into_iter().enumerate() {
            assert_eq!(kind.index(), index);
        }
    }

    #[test]
    fn the_default_strips_hidden_content_and_scans_visible_content() {
        let policy = HiddenContentPolicy::default();
        assert_eq!(
            policy.disposition(ContentKind::Comment),
            ContentDisposition::Strip
        );
        assert_eq!(
            policy.disposition(ContentKind::Body),
            ContentDisposition::Scan
        );
    }

    #[test]
    fn a_class_entry_wins_over_the_default() {
        let policy = HiddenContentPolicy::default()
            .with_default(ContentDisposition::Scan)
            .with_kind(ContentKind::Transport, ContentDisposition::Flag);
        assert_eq!(
            policy.disposition(ContentKind::Properties),
            ContentDisposition::Scan
        );
        assert_eq!(
            policy.disposition(ContentKind::Transport),
            ContentDisposition::Flag
        );
    }

    #[test]
    #[should_panic(expected = "visible content is always scanned")]
    fn a_visible_class_is_not_configurable() {
        let _ =
            HiddenContentPolicy::default().with_kind(ContentKind::Body, ContentDisposition::Flag);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_policy_naming_visible_content_is_refused() {
        let read = |json| serde_json::from_value::<HiddenContentPolicy>(json);
        assert!(read(serde_json::json!({ "kinds": { "form_field": "flag" } })).is_err());
        assert!(read(serde_json::json!({ "kinds": { "body": "strip" } })).is_err());
        let policy =
            read(serde_json::json!({ "default": "scan", "kinds": { "comment": "flag" } })).unwrap();
        assert_eq!(
            policy,
            HiddenContentPolicy::default()
                .with_default(ContentDisposition::Scan)
                .with_kind(ContentKind::Comment, ContentDisposition::Flag)
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn an_unknown_entry_is_refused() {
        let read = |json| serde_json::from_value::<HiddenContentPolicy>(json);
        assert!(read(serde_json::json!({ "categories": { "metadata": "scan" } })).is_err());
        assert!(read(serde_json::json!({ "kinds": { "metadata": "scan" } })).is_err());
    }

    #[test]
    fn only_what_a_format_surfaces_is_kept() {
        let resolved = EffectiveContentPolicy::strip_all();
        assert!(resolved.keeps(ContentKind::Body));
        assert!(!resolved.keeps_hidden());
        let resolved = HiddenContentPolicy::default().resolve(|_| false);
        assert!(!resolved.keeps(ContentKind::Body));
        assert!(!resolved.keeps(ContentKind::FormField));
    }

    /// Two policies asking the same of every kind digest alike, however they
    /// are written.
    #[test]
    fn a_policy_digests_what_it_asks() {
        let by_default = HiddenContentPolicy::default().with_default(ContentDisposition::Scan);
        let by_kind = HiddenContentPolicy::default().with_kinds(
            ContentKind::ALL
                .into_iter()
                .filter(|kind| !kind.is_visible()),
            ContentDisposition::Scan,
        );
        assert_ne!(by_default, by_kind);
        assert_eq!(by_default.digest(), by_kind.digest());
        assert_ne!(by_default.digest(), HiddenContentPolicy::default().digest());
    }

    #[test]
    fn what_a_format_cannot_surface_is_stripped_as_unsupported() {
        let policy = HiddenContentPolicy::default()
            .with_kinds(
                [ContentKind::Properties, ContentKind::Transport],
                ContentDisposition::Scan,
            )
            .with_kind(ContentKind::Script, ContentDisposition::Flag);
        let resolved = policy.resolve(|kind| kind != ContentKind::Transport);
        assert_eq!(
            resolved.disposition(ContentKind::Properties),
            ContentDisposition::Scan
        );
        assert_eq!(
            resolved.stripped_by(ContentKind::Transport),
            StrippedBy::Format
        );
        // What can never be kept is not, whatever the format says.
        assert_eq!(
            resolved.disposition(ContentKind::Script),
            ContentDisposition::Strip
        );
        assert_eq!(
            resolved.stripped_by(ContentKind::Comment),
            StrippedBy::Policy
        );
        // An item of a kind the format keeps is one it could not.
        assert_eq!(
            resolved.stripped_by(ContentKind::Properties),
            StrippedBy::Format
        );
    }

    /// A policy's schema names every hidden kind, and no visible one.
    #[cfg(feature = "schema")]
    #[test]
    fn a_policy_schema_names_only_hidden_kinds() {
        let schema = serde_json::to_value(schemars::schema_for!(HiddenContentPolicy)).unwrap();
        let kinds = schema
            .pointer("/properties/kinds/properties")
            .and_then(Value::as_object)
            .expect("kinds keyed by name");
        for kind in ContentKind::ALL {
            assert_eq!(
                kinds.contains_key(kind.name()),
                !kind.is_visible(),
                "{kind}"
            );
        }
        assert_eq!(
            schema.pointer("/properties/kinds/additionalProperties"),
            Some(&Value::Bool(false))
        );
    }

    #[test]
    fn a_reserved_label_names_its_kind() {
        for kind in ContentKind::ALL {
            assert_eq!(kind.label().as_str(), format!("hidden:{kind}"));
        }
    }
}
