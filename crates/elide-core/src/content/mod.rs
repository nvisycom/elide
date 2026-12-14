//! What a document's content is, and what a caller wants done with what a
//! reader never sees.
//!
//! - [`ContentClass`]: what a piece of content is (`body`, `properties`,
//!   `comment`, `script`, ...), named by what it is, never by the format that
//!   carries it.
//! - [`ContentCategory`]: the group a class belongs to, the grain a policy
//!   addresses (`metadata`, `collaboration`, ...).
//! - [`ContentDisposition`]: what happens to a class: stripped, scanned, or flagged.
//! - [`HiddenContentPolicy`]: the caller's dispositions, by category and class.
//! - [`EffectiveContentPolicy`]: a policy resolved against what one format can surface,
//!   which is all a format ever reads.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::audit::{AuditHash, AuditHasher};
use crate::entity::LabelRef;

/// Declares a fieldless enum from one list of its variants.
///
/// Each variant has its discriminant and the name it serializes as, which
/// `ALL`, `name`, `Display`, and, `@labelled`, a reserved `label` read.
macro_rules! named_enum {
    (
        @labelled($prefix:literal)
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($(#[$doc:meta])* $variant:ident = $value:tt => $str:literal,)*
        }
    ) => {
        named_enum! {
            $(#[$meta])*
            pub enum $name {
                $($(#[$doc])* $variant = $value => $str,)*
            }
        }

        impl $name {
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
    };
    (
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
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

named_enum! {
    /// The group a [`ContentClass`] belongs to: the grain a policy addresses.
    ///
    /// [`Visible`](Self::Visible) is content a reader perceives, always scanned;
    /// every other category is hidden content, whose disposition the caller
    /// chooses.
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
            description = "The group a content class belongs to, the grain a policy addresses. \
            `visible` content is always scanned; every other category is hidden content, \
            whose disposition the caller chooses."
        )
    )]
    pub enum ContentCategory {
        /// Content a reader perceives.
        Visible = 0 => "visible",
        /// Descriptive data about the document.
        Metadata = 1 => "metadata",
        /// The record of people working on the document: comments, revisions,
        /// annotations.
        Collaboration = 2 => "collaboration",
        /// Content the file carries that is not part of what a reader sees: an
        /// earlier version, content never displayed.
        Remnant = 3 => "remnant",
        /// Rendered previews.
        Preview = 4 => "preview",
        /// References to resources outside the document.
        Reference = 5 => "reference",
        /// Content that runs: scripts, macros, actions, controls, add-ins.
        Active = 6 => "active",
        /// Traces of the document's origin: identifiers, paths, printers,
        /// application data, signatures, credentials.
        Trace = 7 => "trace",
        /// Embedded files no format reads.
        Embedded = 8 => "embedded",
    }
}

named_enum! {
    @labelled("hidden:")
    /// What a piece of content is.
    ///
    /// A class names what content is, never the format that carries it: EXIF,
    /// XMP, a PDF's document information, an ID3 tag, and an HTML `<meta>` field
    /// are all [`Properties`](Self::Properties). Every class belongs to one
    /// [`ContentCategory`], its [`category`](Self::category). One instance of a
    /// class (one property, one comment) is an item.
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
            `<meta>` field are all `properties`. Every class belongs to one category."
        )
    )]
    pub enum ContentClass {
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

impl ContentClass {
    /// The category this class belongs to.
    #[must_use]
    pub const fn category(self) -> ContentCategory {
        match self {
            Self::Body | Self::FormField | Self::Navigation | Self::AltText => {
                ContentCategory::Visible
            }
            Self::Properties | Self::CustomData | Self::Transport => ContentCategory::Metadata,
            Self::Comment | Self::Revision | Self::Annotation => ContentCategory::Collaboration,
            Self::PriorVersion | Self::Undisplayed => ContentCategory::Remnant,
            Self::Thumbnail => ContentCategory::Preview,
            Self::Link | Self::DataConnection => ContentCategory::Reference,
            Self::Script | Self::Macro | Self::Action | Self::Control | Self::AddIn => {
                ContentCategory::Active
            }
            Self::Identifier
            | Self::FilePath
            | Self::Printer
            | Self::ApplicationData
            | Self::Signature
            | Self::Credential => ContentCategory::Trace,
            Self::Unreadable => ContentCategory::Embedded,
        }
    }

    /// Whether a reader perceives content of this class.
    #[must_use]
    pub const fn is_visible(self) -> bool {
        matches!(self.category(), ContentCategory::Visible)
    }

    /// Whether content of this class can never be kept, whatever a policy asks.
    ///
    /// It runs, it breaks on any edit, it holds a secret, or nothing reads it,
    /// so no format surfaces it.
    #[must_use]
    pub const fn is_never_kept(self) -> bool {
        matches!(
            self.category(),
            ContentCategory::Active | ContentCategory::Embedded
        ) || matches!(self, Self::Signature | Self::Credential)
    }

    /// The class's position in [`ALL`](Self::ALL).
    const fn index(self) -> usize {
        self as usize
    }
}

/// What happens to content of one class.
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
        description = "What happens to content of one class. `strip` removes it at decode and \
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
    /// declares, labelled by its own label or its class's reserved label.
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
/// A class's disposition is its own entry, else its category's, else the
/// default. Visible content is not configurable: it is always scanned, so a
/// policy holds no entry for a visible class or category, and one read with
/// such an entry is refused. What a format can do is another matter:
/// [`resolve`](Self::resolve) settles the two.
///
/// It is cheap to clone, so one policy can govern a whole document tree. Its
/// digest is what it asks for each class, so two policies that ask the same
/// digest alike however they are written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "PolicyEntries"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "What a caller wants done with each kind of hidden content. A class's \
        disposition is its own entry, else its category's, else the default (`strip`). \
        Visible content is always scanned, and an entry naming it is refused."
    )
)]
pub struct HiddenContentPolicy(Arc<PolicyEntries>);

/// The entries of a [`HiddenContentPolicy`], as written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
struct PolicyEntries {
    /// The disposition of a class no entry names.
    default: ContentDisposition,
    /// Dispositions by hidden category.
    categories: BTreeMap<ContentCategory, ContentDisposition>,
    /// Dispositions by hidden class, over their category's.
    classes: BTreeMap<ContentClass, ContentDisposition>,
}

#[cfg(feature = "serde")]
impl Serialize for HiddenContentPolicy {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl TryFrom<PolicyEntries> for HiddenContentPolicy {
    type Error = String;

    fn try_from(entries: PolicyEntries) -> Result<Self, Self::Error> {
        if entries.categories.contains_key(&ContentCategory::Visible) {
            return Err("category `visible` is visible content, which is always scanned".into());
        }
        if let Some(class) = entries.classes.keys().find(|class| class.is_visible()) {
            return Err(format!(
                "class `{class}` is visible content, which is always scanned"
            ));
        }
        Ok(Self(Arc::new(entries)))
    }
}

impl AuditHash for HiddenContentPolicy {
    /// What the policy asks for each class, in [`ContentClass::ALL`] order.
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&ContentClass::ALL.map(|class| self.disposition(class)));
    }
}

impl HiddenContentPolicy {
    /// The policy that strips all hidden content.
    #[must_use]
    pub fn strip_all() -> Self {
        Self::default()
    }

    /// The policy scanning each of `classes`, every other hidden class
    /// stripped.
    ///
    /// # Panics
    ///
    /// If one of `classes` is visible: visible content is always scanned.
    #[must_use]
    pub fn scanning(classes: impl IntoIterator<Item = ContentClass>) -> Self {
        classes.into_iter().fold(Self::default(), |policy, class| {
            policy.with_class(class, ContentDisposition::Scan)
        })
    }

    /// This policy with `disposition` for every class no entry names.
    #[must_use]
    pub fn with_default(mut self, disposition: ContentDisposition) -> Self {
        Arc::make_mut(&mut self.0).default = disposition;
        self
    }

    /// This policy with `category` set to `disposition`.
    ///
    /// # Panics
    ///
    /// If `category` is [`Visible`](ContentCategory::Visible): visible content
    /// is always scanned.
    #[must_use]
    pub fn with_category(
        mut self,
        category: ContentCategory,
        disposition: ContentDisposition,
    ) -> Self {
        assert!(
            category != ContentCategory::Visible,
            "visible content is always scanned"
        );
        Arc::make_mut(&mut self.0)
            .categories
            .insert(category, disposition);
        self
    }

    /// This policy with `class` set to `disposition`.
    ///
    /// # Panics
    ///
    /// If `class` is visible: visible content is always scanned.
    #[must_use]
    pub fn with_class(mut self, class: ContentClass, disposition: ContentDisposition) -> Self {
        assert!(!class.is_visible(), "visible content is always scanned");
        Arc::make_mut(&mut self.0)
            .classes
            .insert(class, disposition);
        self
    }

    /// The disposition this policy asks for `class`.
    ///
    /// It is always [`Scan`](ContentDisposition::Scan) for a visible class.
    #[must_use]
    pub fn disposition(&self, class: ContentClass) -> ContentDisposition {
        if class.is_visible() {
            return ContentDisposition::Scan;
        }
        let entries = &*self.0;
        entries
            .classes
            .get(&class)
            .or_else(|| entries.categories.get(&class.category()))
            .copied()
            .unwrap_or(entries.default)
    }

    /// This policy resolved against a format that `surfaces` the classes it
    /// says.
    ///
    /// A class kept by the policy but not surfaced, or never kept at all, is
    /// stripped instead. A format always surfaces its body.
    pub fn resolve(&self, surfaces: impl Fn(ContentClass) -> bool) -> EffectiveContentPolicy {
        let asked = ContentClass::ALL.map(|class| self.disposition(class));
        let resolved = ContentClass::ALL.map(|class| {
            if !class.is_never_kept() && surfaces(class) {
                asked[class.index()]
            } else {
                ContentDisposition::Strip
            }
        });
        let keeps_hidden = ContentClass::ALL
            .iter()
            .any(|class| !class.is_visible() && resolved[class.index()].keeps());
        EffectiveContentPolicy {
            asked,
            resolved,
            keeps_hidden,
        }
    }
}

/// How many classes there are.
const CLASSES: usize = ContentClass::ALL.len();

/// A [`HiddenContentPolicy`] resolved against what one format can surface.
///
/// It holds what the caller asked for each class, and what the format will do.
/// A format reads only this, so no policy decision lives in a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveContentPolicy {
    asked: [ContentDisposition; CLASSES],
    resolved: [ContentDisposition; CLASSES],
    keeps_hidden: bool,
}

impl EffectiveContentPolicy {
    /// The policy that strips every hidden class and scans every visible one.
    ///
    /// For a format that surfaces only visible content.
    #[must_use]
    pub fn strip_all() -> Self {
        HiddenContentPolicy::strip_all().resolve(ContentClass::is_visible)
    }

    /// What happens to `class`.
    #[must_use]
    pub const fn disposition(&self, class: ContentClass) -> ContentDisposition {
        self.resolved[class.index()]
    }

    /// Whether content of `class` is kept.
    #[must_use]
    pub const fn keeps(&self, class: ContentClass) -> bool {
        self.disposition(class).keeps()
    }

    /// Whether any hidden class is kept.
    ///
    /// When none is, no stream holds hidden content to select.
    #[must_use]
    pub const fn keeps_hidden(&self) -> bool {
        self.keeps_hidden
    }

    /// What the caller asked for `class`, before the format was considered.
    #[must_use]
    pub const fn asked(&self, class: ContentClass) -> ContentDisposition {
        self.asked[class.index()]
    }

    /// Who strips an item of `class` that is stripped.
    ///
    /// The policy, when it asked to strip the class; else the format, which
    /// cannot keep the class or this item of it (a camera's maker note among
    /// the EXIF fields it surfaces).
    #[must_use]
    pub const fn stripped_by(&self, class: ContentClass) -> StrippedBy {
        if self.asked(class).keeps() {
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
        format, which could not keep what the policy asked (`format`): the class, or an item of \
        a class it keeps."
    )
)]
pub enum StrippedBy {
    /// The policy, which asked for it.
    Policy = 0,
    /// The format, which cannot surface what the policy asked to keep: the
    /// class, or this item of a class it keeps (a camera's maker note among
    /// the EXIF fields it surfaces).
    Format = 1,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "serde")]
    #[test]
    fn names_are_what_they_serialize_as() {
        for class in ContentClass::ALL {
            assert_eq!(serde_json::to_value(class).unwrap(), class.name());
        }
        for category in ContentCategory::ALL {
            assert_eq!(serde_json::to_value(category).unwrap(), category.name());
        }
    }

    #[test]
    fn all_lists_every_class_at_its_index() {
        for (index, class) in ContentClass::ALL.into_iter().enumerate() {
            assert_eq!(class.index(), index);
        }
    }

    #[test]
    fn the_default_strips_hidden_content_and_scans_visible_content() {
        let policy = HiddenContentPolicy::default();
        assert_eq!(
            policy.disposition(ContentClass::Comment),
            ContentDisposition::Strip
        );
        assert_eq!(
            policy.disposition(ContentClass::Body),
            ContentDisposition::Scan
        );
    }

    #[test]
    fn a_class_entry_wins_over_its_category_over_the_default() {
        let policy = HiddenContentPolicy::default()
            .with_category(ContentCategory::Metadata, ContentDisposition::Scan)
            .with_class(ContentClass::Transport, ContentDisposition::Flag);
        assert_eq!(
            policy.disposition(ContentClass::Properties),
            ContentDisposition::Scan
        );
        assert_eq!(
            policy.disposition(ContentClass::Transport),
            ContentDisposition::Flag
        );
        assert_eq!(
            policy.disposition(ContentClass::Comment),
            ContentDisposition::Strip
        );
    }

    #[test]
    #[should_panic(expected = "visible content is always scanned")]
    fn a_visible_category_is_not_configurable() {
        let _ = HiddenContentPolicy::default()
            .with_category(ContentCategory::Visible, ContentDisposition::Strip);
    }

    #[test]
    #[should_panic(expected = "visible content is always scanned")]
    fn a_visible_class_is_not_configurable() {
        let _ =
            HiddenContentPolicy::default().with_class(ContentClass::Body, ContentDisposition::Flag);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_policy_naming_visible_content_is_refused() {
        let read = |json| serde_json::from_value::<HiddenContentPolicy>(json);
        assert!(read(serde_json::json!({ "categories": { "visible": "strip" } })).is_err());
        assert!(read(serde_json::json!({ "classes": { "form_field": "flag" } })).is_err());
        let policy =
            read(serde_json::json!({ "default": "scan", "classes": { "comment": "flag" } }))
                .unwrap();
        assert_eq!(
            policy,
            HiddenContentPolicy::default()
                .with_default(ContentDisposition::Scan)
                .with_class(ContentClass::Comment, ContentDisposition::Flag)
        );
    }

    #[test]
    fn only_what_a_format_surfaces_is_kept() {
        let resolved = EffectiveContentPolicy::strip_all();
        assert!(resolved.keeps(ContentClass::Body));
        assert!(!resolved.keeps_hidden());
        let resolved = HiddenContentPolicy::default().resolve(|_| false);
        assert!(!resolved.keeps(ContentClass::Body));
        assert!(!resolved.keeps(ContentClass::FormField));
    }

    /// Two policies asking the same of every class digest alike, however they
    /// are written.
    #[test]
    fn a_policy_digests_what_it_asks() {
        let by_category = HiddenContentPolicy::default()
            .with_category(ContentCategory::Collaboration, ContentDisposition::Scan);
        let by_class = [
            ContentClass::Comment,
            ContentClass::Revision,
            ContentClass::Annotation,
        ]
        .into_iter()
        .fold(HiddenContentPolicy::default(), |policy, class| {
            policy.with_class(class, ContentDisposition::Scan)
        });
        assert_ne!(by_category, by_class);
        assert_eq!(by_category.digest(), by_class.digest());
        assert_ne!(
            by_category.digest(),
            HiddenContentPolicy::default().digest()
        );
    }

    #[test]
    fn what_a_format_cannot_surface_is_stripped_as_unsupported() {
        let policy = HiddenContentPolicy::default()
            .with_category(ContentCategory::Metadata, ContentDisposition::Scan)
            .with_category(ContentCategory::Active, ContentDisposition::Flag);
        let resolved = policy.resolve(|class| class != ContentClass::Transport);
        assert_eq!(
            resolved.disposition(ContentClass::Properties),
            ContentDisposition::Scan
        );
        assert_eq!(
            resolved.stripped_by(ContentClass::Transport),
            StrippedBy::Format
        );
        // What can never be kept is not, whatever the format says.
        assert_eq!(
            resolved.disposition(ContentClass::Script),
            ContentDisposition::Strip
        );
        assert_eq!(
            resolved.stripped_by(ContentClass::Comment),
            StrippedBy::Policy
        );
        // An item of a class the format keeps is one it could not.
        assert_eq!(
            resolved.stripped_by(ContentClass::Properties),
            StrippedBy::Format
        );
    }

    #[test]
    fn a_reserved_label_names_its_class() {
        for class in ContentClass::ALL {
            assert_eq!(class.label().as_str(), format!("hidden:{class}"));
        }
    }
}
