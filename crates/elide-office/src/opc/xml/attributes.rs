//! [`TextAttribute`]: an attribute whose value is text a person wrote.
//!
//! Element extraction (reading text nodes) never sees such a value.
//!
//! A format names its text attributes in two closed lists. One whose content
//! is kept (a sheet name, a dropdown entry, alternative text, a comment's
//! author while comments are kept) is surfaced for detection like element
//! text, through the format's [`PartClassifier::text_attributes`] and the
//! shared [`ALT_TEXT`], each saying what it [`Holds`] when that is not the
//! body. One that cannot be redacted in place (a date) is stripped by
//! [`HiddenAttributes`] and recorded.
//!
//! What element text holds, when it is more than the body, is named in one
//! table too: each [`HoldingElement`], by namespace and local name, with the
//! unit of hidden content it stands for, if any, which goes whole when what it
//! says is redacted away.
//!
//! [`PartClassifier::text_attributes`]: crate::opc::PartClassifier::text_attributes

use elide_core::content::ContentKind;
use elide_core::entity::{LabelRef, builtins};

use crate::opc::xml::edit::{Attribute, Local, Name, Rules};
use crate::opc::xml::ns::{P, P188, THREADED, VML, VML_OFFICE, W, X};

/// The namespace a [`TextAttribute`] part matches.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Ns {
    /// Any namespace, or none.
    Any,
    /// Exactly this namespace.
    In(&'static str),
    /// No namespace: an unqualified attribute.
    Unqualified,
}

impl Ns {
    fn matches(self, namespace: Option<&str>) -> bool {
        match self {
            Self::Any => true,
            Self::In(expected) => namespace == Some(expected),
            Self::Unqualified => namespace.is_none(),
        }
    }
}

/// An attribute that carries text a person wrote: the element it sits on and
/// its own name, each matched by namespace and local name.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TextAttribute {
    pub(crate) element: (Ns, Local),
    pub(crate) attribute: (Ns, &'static str),
    /// What the value is, when it is not the body.
    pub(crate) holds: Option<Holds>,
}

impl TextAttribute {
    /// The attribute `attribute` on the element `element`.
    pub(crate) const fn new(element: (Ns, Local), attribute: (Ns, &'static str)) -> Self {
        Self {
            element,
            attribute,
            holds: None,
        }
    }

    /// The unqualified attribute `attribute` on the element `element` in any
    /// namespace.
    pub(crate) const fn unqualified(element: &'static str, attribute: &'static str) -> Self {
        Self::new(
            (Ns::Any, Local::Exact(element)),
            (Ns::Unqualified, attribute),
        )
    }

    /// This attribute, its value what `holds` says.
    pub(crate) const fn of(mut self, holds: Holds) -> Self {
        self.holds = Some(holds);
        self
    }

    /// Whether `attribute` on `element` is this one.
    pub(crate) fn matches(&self, element: Name<'_>, attribute: Name<'_>) -> bool {
        let (element_ns, element_local) = self.element;
        let (attribute_ns, attribute_local) = self.attribute;
        element_ns.matches(element.namespace)
            && element_local.matches(element.local)
            && attribute_ns.matches(attribute.namespace)
            && attribute.local == attribute_local
    }
}

/// What a span of a part holds, when its format knows it is more than the
/// document's body: its [`kind`] and, when the whole span is one thing, its
/// [`label`].
///
/// [`kind`]: Self::kind
/// [`label`]: Self::label
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    /// What a comment says.
    CommentText,
    /// Who wrote a comment.
    CommentAuthor,
    /// What a tracked deletion removed.
    DeletedText,
    /// Who made a tracked change.
    ChangeAuthor,
    /// A person's name in the body (who last changed a scenario).
    PersonName,
    /// Text presented in place of a picture or a table, or shown on hover.
    AltText,
    /// A form field's value, entries, or label.
    FormField,
}

impl Holds {
    /// The kind of content the span is, `None` for the body.
    pub(crate) fn kind(self) -> Option<ContentKind> {
        match self {
            Self::CommentText | Self::CommentAuthor => Some(ContentKind::Comment),
            Self::DeletedText | Self::ChangeAuthor => Some(ContentKind::Revision),
            Self::PersonName => None,
            Self::AltText => Some(ContentKind::AltText),
            Self::FormField => Some(ContentKind::FormField),
        }
    }

    /// What the whole span is, when its format knows.
    pub(crate) fn label(self) -> Option<LabelRef> {
        let label = match self {
            Self::CommentText | Self::DeletedText => &builtins::COMMUNICATIONS_CONTENT,
            Self::CommentAuthor | Self::ChangeAuthor | Self::PersonName => &builtins::PERSON_NAME,
            Self::AltText | Self::FormField => return None,
        };
        Some(label.to_ref())
    }
}

/// An element whose text is more than the body: what that text [`Holds`], and
/// the [`UnitKind`] of unit the element stands for, if it is one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HoldingElement {
    /// The element's namespace and local name.
    pub(crate) name: (&'static str, &'static str),
    pub(crate) holds: Holds,
    pub(crate) unit: Option<UnitKind>,
}

/// A unit of hidden content, which goes whole when what it says is redacted
/// away, by what else goes with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitKind {
    /// Nothing else: a tracked deletion, a presentation comment or reply.
    Alone,
    /// A Word comment's anchors in the stories, by its id.
    WordComment,
    /// A workbook comment's threaded comments and note shape, by its cell.
    SheetComment,
    /// A threaded comment's replies, by its id, and when it starts a thread,
    /// the workbook comment mirroring it on its cell.
    ThreadedComment,
}

impl HoldingElement {
    const fn new(name: (&'static str, &'static str), holds: Holds) -> Self {
        Self {
            name,
            holds,
            unit: None,
        }
    }

    const fn unit(mut self, kind: UnitKind) -> Self {
        self.unit = Some(kind);
        self
    }

    /// The element `local` in `namespace`, if its text is more than the body.
    pub(crate) fn of(namespace: Option<&str>, local: &str) -> Option<&'static Self> {
        let namespace = namespace?;
        HOLDING_ELEMENTS
            .iter()
            .find(|element| element.name == (namespace, local))
    }
}

/// The elements whose text is more than the body, in every format.
const HOLDING_ELEMENTS: &[HoldingElement] = &[
    HoldingElement::new((W, "del"), Holds::DeletedText).unit(UnitKind::Alone),
    // The source of a move stays, emptied: it is paired with its destination by
    // range marks that can span several sources, so taking one away would
    // leave a half move.
    HoldingElement::new((W, "moveFrom"), Holds::DeletedText),
    HoldingElement::new((W, "comment"), Holds::CommentText).unit(UnitKind::WordComment),
    HoldingElement::new((P, "cm"), Holds::CommentText).unit(UnitKind::Alone),
    HoldingElement::new((P188, "cm"), Holds::CommentText).unit(UnitKind::Alone),
    HoldingElement::new((P188, "reply"), Holds::CommentText).unit(UnitKind::Alone),
    HoldingElement::new((X, "comment"), Holds::CommentText).unit(UnitKind::SheetComment),
    HoldingElement::new((X, "author"), Holds::CommentAuthor),
    HoldingElement::new((THREADED, "threadedComment"), Holds::CommentText)
        .unit(UnitKind::ThreadedComment),
];

/// Element rules for the hidden attributes `attributes`, all of them the one
/// item of hidden content `content`: each is removed from every element, or,
/// for attributes a format requires and so cannot remove, given the neutral
/// `value`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HiddenAttributes {
    content: ContentKind,
    attributes: &'static [TextAttribute],
    treatment: Treatment,
}

/// What [`HiddenAttributes`] does with each attribute it matches.
#[derive(Debug, Clone, Copy)]
enum Treatment {
    /// Remove it.
    Strip,
    /// Give it this neutral value, for an attribute a format requires.
    Neutralize(&'static str),
}

impl HiddenAttributes {
    /// Rules removing `attributes`, the hidden content `content`.
    pub(crate) const fn strip(content: ContentKind, attributes: &'static [TextAttribute]) -> Self {
        Self {
            content,
            attributes,
            treatment: Treatment::Strip,
        }
    }

    /// Rules giving `attributes` the neutral `value`, the hidden content
    /// `content`.
    pub(crate) const fn neutralize(
        content: ContentKind,
        attributes: &'static [TextAttribute],
        value: &'static str,
    ) -> Self {
        Self {
            content,
            attributes,
            treatment: Treatment::Neutralize(value),
        }
    }

    /// Whether `attribute` on `element` is one of these.
    fn matches(&self, element: Name<'_>, attribute: &Attribute<'_>) -> bool {
        self.attributes
            .iter()
            .any(|text| text.matches(element, attribute.name))
    }
}

impl Rules for HiddenAttributes {
    fn content(&self) -> Option<ContentKind> {
        Some(self.content)
    }

    fn removes_attribute(&self, element: Name<'_>, attribute: &Attribute<'_>) -> bool {
        matches!(self.treatment, Treatment::Strip) && self.matches(element, attribute)
    }

    fn neutralizes_attribute(
        &self,
        element: Name<'_>,
        attribute: &Attribute<'_>,
    ) -> Option<&'static str> {
        match self.treatment {
            Treatment::Neutralize(value) if self.matches(element, attribute) => Some(value),
            _ => None,
        }
    }
}

/// The neutral timestamp a required date is given: the same for every date, so
/// it says nothing about when.
pub(crate) const NEUTRAL_DATE: &str = "1970-01-01T00:00:00Z";

/// Alternative text, in every format, surfaced as what it is: the description
/// and title of a drawing or picture, a legacy VML shape's alternative text and
/// title (which may hold the file name the picture was inserted from), and the
/// tooltip a hyperlink shows on hover.
pub(crate) const ALT_TEXT: &[TextAttribute] = &[
    TextAttribute::unqualified("docPr", "descr").of(Holds::AltText),
    TextAttribute::unqualified("docPr", "title").of(Holds::AltText),
    TextAttribute::unqualified("cNvPr", "descr").of(Holds::AltText),
    TextAttribute::unqualified("cNvPr", "title").of(Holds::AltText),
    TextAttribute::new((Ns::In(VML), Local::Any), (Ns::Unqualified, "alt")).of(Holds::AltText),
    TextAttribute::new((Ns::In(VML), Local::Any), (Ns::Unqualified, "title")).of(Holds::AltText),
    TextAttribute::new(
        (Ns::In(VML), Local::Exact("imagedata")),
        (Ns::In(VML_OFFICE), "title"),
    )
    .of(Holds::AltText),
    TextAttribute::new((Ns::Any, Local::Exact("hyperlink")), (Ns::Any, "tooltip"))
        .of(Holds::AltText),
    TextAttribute::unqualified("hlinkClick", "tooltip").of(Holds::AltText),
    TextAttribute::unqualified("hlinkHover", "tooltip").of(Holds::AltText),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opc::xml::edit::{Edit, expect_edit};

    const DESCRIPTION: &[TextAttribute] = &[TextAttribute::unqualified("cNvPr", "descr")];

    #[test]
    fn strips_a_named_attribute_from_any_namespace() {
        let raw =
            r#"<p:cNvPr xmlns:p="urn:p" id="2" name="Picture 1" descr="C:\Users\jane\photo.jpg"/>"#;
        let rules = HiddenAttributes::strip(ContentKind::AltText, DESCRIPTION);
        let edited = expect_edit(raw, &rules);
        assert_eq!(edited.count, 1);
        assert_eq!(
            edited.spliced.text,
            r#"<p:cNvPr xmlns:p="urn:p" id="2" name="Picture 1"/>"#
        );
    }

    #[test]
    fn a_neutralized_attribute_edits_once() {
        const CREATED: &[TextAttribute] = &[TextAttribute::unqualified("cm", "created")];
        let rules = HiddenAttributes::neutralize(ContentKind::Comment, CREATED, NEUTRAL_DATE);
        let raw = r#"<cm id="1" created="2024-05-06T07:08:09.123"/>"#;
        let edited = expect_edit(raw, &rules);
        assert_eq!(
            edited.spliced.text,
            format!(r#"<cm id="1" created="{NEUTRAL_DATE}"/>"#)
        );
        assert!(rules.apply(&edited.spliced.text).unwrap().is_none());
    }
}
