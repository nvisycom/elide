//! What an HTML `<meta>` tag is: one that renders the page, or a property
//! labelled by its name.

use elide_core::entity::{LabelRef, builtins};

use super::dom::Element;

/// A field of the document's properties: its name, and what its value is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PropertyField {
    /// The field's name, as a browser reads it (`author`, `og:title`).
    pub(super) name: String,
    /// What the field's value is.
    pub(super) label: LabelRef,
}

/// The `http-equiv` directives that only affect how the page renders.
const RENDER_DIRECTIVES: [&str; 5] = [
    "content-type",
    "content-language",
    "x-ua-compatible",
    "content-security-policy",
    "default-style",
];

/// The attributes that name a `<meta>` field, in the order they are read.
const FIELD_NAMES: [&str; 3] = ["name", "property", "itemprop"];

/// The attributes besides the [`FIELD_NAMES`] that decide what a `<meta>` tag
/// is.
const CLASSIFYING: [&str; 3] = ["http-equiv", "charset", "content"];

/// An HTML `<meta>` tag as a browser reads it: every attribute in source order,
/// blank and valueless ones included, with the first of a repeated key winning.
///
/// Keys and values are compared as a browser compares them: in any case, each
/// value trimmed.
pub(super) struct MetaTag<'a> {
    attributes: Vec<(&'a str, &'a str)>,
}

impl<'a> MetaTag<'a> {
    /// The tag with `attributes`, each a key and its value with its character
    /// references decoded, a valueless attribute having an empty one.
    pub(super) fn new(attributes: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let attributes = attributes
            .into_iter()
            .map(|(key, value)| (key, value.trim()))
            .collect();
        Self { attributes }
    }

    /// The `<meta>` tag `element`.
    pub(super) fn of(element: &'a Element) -> Self {
        Self::new(
            element
                .attributes
                .iter()
                .map(|attr| (attr.key.as_str(), attr.value.as_str())),
        )
    }

    /// The value a browser reads for `key`.
    fn attribute(&self, key: &str) -> Option<&'a str> {
        self.attributes
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| *value)
    }

    /// The tag's `http-equiv` directive.
    pub(super) fn directive(&self) -> Option<&'a str> {
        self.attribute("http-equiv")
    }

    /// Whether a classifying attribute is written twice. A browser ignores the
    /// later copy, but its value is still in the document.
    fn repeats_classifying(&self) -> bool {
        FIELD_NAMES.iter().chain(&CLASSIFYING).any(|key| {
            let copies = self
                .attributes
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case(key));
            copies.count() > 1
        })
    }

    /// The names of the fields the tag declares.
    fn field_names(&self) -> impl Iterator<Item = &'a str> + '_ {
        FIELD_NAMES
            .into_iter()
            .filter_map(|key| self.attribute(key))
            .filter(|name| !name.is_empty())
    }

    /// Whether the tag renders the page: the viewport, or a tag naming no field
    /// that sets a rendering `http-equiv` directive or only the character set.
    /// A tag that names any other field is that field, whatever else it sets,
    /// and a character set beside a `content` is no reason to keep that
    /// content. A tag repeating a classifying attribute never renders,
    /// whichever copy is read.
    pub(super) fn renders(&self) -> bool {
        if self.repeats_classifying() {
            return false;
        }
        let viewport = |name: &str| name.eq_ignore_ascii_case("viewport");
        let mut names = self.field_names().peekable();
        if names.peek().is_some() {
            return self.attribute("name").is_some_and(viewport) && names.all(viewport);
        }
        self.directive().is_some_and(|directive| {
            RENDER_DIRECTIVES
                .iter()
                .any(|r| directive.eq_ignore_ascii_case(r))
        }) || (self.attribute("charset").is_some()
            && self.attribute("content").is_none_or(str::is_empty))
    }

    /// The field of the document's properties the tag's `content` is, or
    /// `None` when the tag renders the page rather than describing it.
    ///
    /// The field is named by its `name`, `property`, `itemprop`, or
    /// `http-equiv`, read as a browser reads it, or `content` when the tag
    /// names none. A name this table does not know is still a field, labelled
    /// [`UNRESOLVED`].
    ///
    /// [`UNRESOLVED`]: builtins::UNRESOLVED
    pub(super) fn field(&self) -> Option<PropertyField> {
        if self.renders() {
            return None;
        }
        let name = self
            .field_names()
            .find(|name| !name.eq_ignore_ascii_case("viewport"))
            .or_else(|| self.field_names().next())
            .or_else(|| self.directive())
            .filter(|name| !name.is_empty())
            .unwrap_or("content")
            .to_ascii_lowercase();
        let label = match name.as_str() {
            "author" | "creator" | "dc.creator" | "article:author" | "book:author" => {
                &builtins::PERSON_NAME
            }
            "twitter:creator" | "twitter:site" => &builtins::USERNAME,
            "title"
            | "subject"
            | "description"
            | "keywords"
            | "dc.title"
            | "dc.subject"
            | "dc.description"
            | "og:title"
            | "og:description"
            | "twitter:title"
            | "twitter:description" => &builtins::COMMUNICATIONS_CONTENT,
            "date"
            | "dc.date"
            | "article:published_time"
            | "article:modified_time"
            | "og:updated_time" => &builtins::DATE_TIME,
            "publisher" | "copyright" | "dc.publisher" | "article:publisher" | "og:site_name" => {
                &builtins::ORGANIZATION_NAME
            }
            "generator" | "application-name" => &builtins::PRODUCT,
            "og:url" | "og:image" | "twitter:image" => &builtins::URL,
            _ => &builtins::UNRESOLVED,
        };
        Some(PropertyField {
            name,
            label: LabelRef::from(&**label),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The label of a `<meta>` tag with `attributes`.
    fn label_of(attributes: &[(&str, &str)]) -> Option<LabelRef> {
        MetaTag::new(attributes.iter().copied())
            .field()
            .map(|field| field.label)
    }

    /// The name of the field of a `<meta>` tag with `attributes`.
    fn name_of(attributes: &[(&str, &str)]) -> Option<String> {
        MetaTag::new(attributes.iter().copied())
            .field()
            .map(|field| field.name)
    }

    #[test]
    fn a_field_is_named_as_a_browser_reads_it() {
        assert_eq!(name_of(&[("NAME", " Author ")]).as_deref(), Some("author"));
        assert_eq!(
            name_of(&[("property", "og:title")]).as_deref(),
            Some("og:title")
        );
        assert_eq!(
            name_of(&[("charset", "utf-8"), ("content", "x")]).as_deref(),
            Some("content")
        );
        assert_eq!(name_of(&[("name", "viewport")]), None);
    }

    #[test]
    fn a_field_is_labelled_by_its_name() {
        let person = LabelRef::from(&*builtins::PERSON_NAME);
        assert_eq!(label_of(&[("name", "author")]), Some(person.clone()));
        assert_eq!(label_of(&[("property", "article:author")]), Some(person));
        let unresolved = LabelRef::from(&*builtins::UNRESOLVED);
        assert_eq!(label_of(&[("name", "theme-color")]), Some(unresolved));
    }

    #[test]
    fn a_tag_that_renders_the_page_is_no_field() {
        assert_eq!(label_of(&[("charset", "utf-8")]), None);
        assert_eq!(label_of(&[("name", "viewport")]), None);
        assert_eq!(label_of(&[("http-equiv", "content-type")]), None);
    }

    #[test]
    fn a_tag_naming_a_field_is_that_field_whatever_else_it_sets() {
        let person = LabelRef::from(&*builtins::PERSON_NAME);
        for other in [("charset", "utf-8"), ("http-equiv", "content-type")] {
            assert_eq!(label_of(&[other, ("name", "author")]), Some(person.clone()));
        }
    }

    #[test]
    fn a_viewport_that_also_names_a_field_is_that_field() {
        let tag = [("name", "viewport"), ("property", "author")];
        assert_eq!(
            label_of(&tag),
            Some(LabelRef::from(&*builtins::PERSON_NAME))
        );
    }

    #[test]
    fn a_character_set_does_not_keep_a_content() {
        let tag = [("charset", "utf-8"), ("content", "jane roe")];
        assert_eq!(label_of(&tag), Some(LabelRef::from(&*builtins::UNRESOLVED)));
    }

    /// Every reading of these is a rendering tag but for the copy a browser
    /// ignores, which is still in the document.
    #[test]
    fn a_repeated_attribute_makes_the_tag_a_field() {
        let unresolved = Some(LabelRef::from(&*builtins::UNRESOLVED));
        for tag in [
            &[("name", ""), ("name", "viewport")][..],
            &[("http-equiv", ""), ("http-equiv", "content-type")],
            &[("name", "viewport"), ("name", "author")],
            &[("charset", "utf-8"), ("content", ""), ("content", "x")],
        ] {
            assert_eq!(label_of(tag), unresolved, "{tag:?}");
        }
    }

    #[test]
    fn a_blank_name_is_read_first_and_names_nothing() {
        let tag = MetaTag::new([("NAME", ""), ("name", "author")]);
        assert_eq!(tag.attribute("name"), Some(""));
    }

    #[test]
    fn an_unrepeated_tag_is_unaffected_by_other_repeats() {
        let tag = [("class", "a"), ("class", "b"), ("name", "viewport")];
        assert_eq!(label_of(&tag), None);
    }

    #[test]
    fn a_value_is_compared_as_a_browser_reads_it() {
        let tag = MetaTag::new([("HTTP-EQUIV", " Content-TYPE ")]);
        assert_eq!(tag.directive(), Some("Content-TYPE"));
        assert!(tag.renders());
    }
}
