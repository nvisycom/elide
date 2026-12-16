//! The allowlist of the package's own XML parts.
//!
//! Those parts are the content-types manifest and the relationships parts.
//!
//! Every other XML part is rebuilt from its schema; these two are written by
//! their own readers, so they are cut down to their OPC vocabulary here
//! instead: [`PackageMarkup`] cuts every element and attribute the vocabulary
//! does not name, and every processing instruction, and [`PackageText`] every
//! text, which neither part holds. What stays is the root, its entries with
//! their own attributes, and namespace declarations. Like every edit, both cut
//! only what they remove, so a clean part is kept byte for byte.

use std::collections::HashSet;
use std::ops::Range;

use elide_core::content::ContentKind;
use elide_core::{Error, Result};
use quick_xml::events::{BytesStart, Event};

use crate::opc::package::content_types::CONTENT_TYPES_PART;
use crate::opc::package::part::PartPath;
use crate::opc::xml::edit::{
    Cut, Edit, Edited, Skipped, SpannedReader, attribute_extent, attribute_source, refuse_doctype,
};
use crate::opc::xml::ns;
use crate::opc::{attribute_value, malformed_xml};

/// The vocabulary of a package part: its root, and each entry the root may hold
/// with the unqualified attributes it may carry.
#[derive(Debug)]
pub(crate) struct Vocabulary {
    /// What the part is called in an error.
    part: &'static str,
    /// The namespace of the root and its entries.
    namespace: &'static str,
    /// The root's local name.
    root: &'static str,
    /// Each entry the root may hold.
    entries: &'static [EntryRule],
}

/// An entry a [`Vocabulary`]'s root may hold.
#[derive(Debug)]
pub(crate) struct EntryRule {
    /// The entry's local name.
    name: &'static str,
    /// The unqualified attributes it may carry.
    attributes: &'static [&'static str],
}

/// The vocabulary of `[Content_Types].xml`.
pub(crate) static CONTENT_TYPES: Vocabulary = Vocabulary {
    part: CONTENT_TYPES_PART,
    namespace: ns::CONTENT_TYPES,
    root: "Types",
    entries: &[
        EntryRule {
            name: "Default",
            attributes: &["Extension", "ContentType"],
        },
        EntryRule {
            name: "Override",
            attributes: &["PartName", "ContentType"],
        },
    ],
};

/// The vocabulary of a relationships part.
pub(crate) static RELATIONSHIPS: Vocabulary = Vocabulary {
    part: "relationships part",
    namespace: ns::RELATIONSHIPS,
    root: "Relationships",
    entries: &[EntryRule {
        name: "Relationship",
        attributes: &["Id", "Type", "Target", "TargetMode"],
    }],
};

/// The vocabulary of the package part `path`, or `None` when it is neither the
/// manifest nor a relationships part.
pub(crate) fn vocabulary_of(path: &PartPath) -> Option<&'static Vocabulary> {
    if path.is_content_types() {
        Some(&CONTENT_TYPES)
    } else if path.is_relationships() {
        Some(&RELATIONSHIPS)
    } else {
        None
    }
}

/// An entry the package part's readers take: its local name, where it is
/// written, and its allowed attributes.
#[derive(Debug)]
pub(crate) struct Entry {
    /// The entry's local name.
    pub(crate) name: &'static str,
    /// The span of its whole element.
    pub(crate) span: Range<usize>,
    /// Its allowed attributes, in the order they are written.
    pub(crate) attributes: Vec<EntryAttribute>,
}

/// An allowed attribute of an [`Entry`].
#[derive(Debug)]
pub(crate) struct EntryAttribute {
    /// The attribute's local name.
    pub(crate) key: &'static str,
    /// Its decoded value.
    pub(crate) value: String,
    /// The range of its value inside the quotes.
    pub(crate) range: Range<usize>,
}

/// The entries of a package part that follow another removal, cut; the part
/// byte for byte otherwise. No hidden content of their own.
pub(crate) enum DropEntries<'a> {
    /// The relationships whose id is one of these, of a relationships part.
    Relationships(&'a HashSet<String>),
    /// The overrides of these parts, of the manifest.
    Overrides(&'a HashSet<PartPath>),
}

impl DropEntries<'_> {
    /// The vocabulary of the part the entries are in, and the attribute that
    /// names one.
    fn named_by(&self) -> (&'static Vocabulary, &'static str) {
        match self {
            Self::Relationships(_) => (&RELATIONSHIPS, "Id"),
            Self::Overrides(_) => (&CONTENT_TYPES, "PartName"),
        }
    }

    /// Whether the entry the attribute value `name` names goes.
    fn drops(&self, name: &str) -> bool {
        match self {
            Self::Relationships(ids) => ids.contains(name),
            Self::Overrides(parts) => parts.contains(&PartPath::from(name.trim_start_matches('/'))),
        }
    }
}

impl Edit for DropEntries<'_> {
    fn content(&self) -> Option<ContentKind> {
        None
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        let (vocabulary, attribute) = self.named_by();
        let spans = entries(raw, vocabulary)?
            .into_iter()
            .filter(|entry| {
                entry
                    .attributes
                    .iter()
                    .any(|attr| attr.key == attribute && self.drops(&attr.value))
            })
            .map(|entry| entry.span)
            .collect();
        Ok(Edited::removing(raw, spans))
    }
}

/// The entries of the package part `xml` as [`PackageMarkup`] keeps them: the
/// root's children in `vocabulary`'s namespace (or none), with their
/// unqualified allowed attributes. Anything the allowlist cuts is not read, so
/// the part reads the same before and after it.
///
/// # Errors
///
/// [`ErrorKind::MalformedInput`] if `xml` is not well-formed, naming the part
/// as `vocabulary` calls it.
///
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(crate) fn entries(xml: &str, vocabulary: &Vocabulary) -> Result<Vec<Entry>> {
    let malformed =
        |e: &dyn std::fmt::Display| Error::malformed(format!("{} malformed: {e}", vocabulary.part));
    let mut reader = SpannedReader::new_ns(xml);
    let mut entries = Vec::new();
    // An entry whose element is still open, read to its end tag.
    let mut open: Option<(Entry, Skipped)> = None;
    let mut depth = 0usize;
    loop {
        let resolved = reader.read_resolved_event().map_err(|e| malformed(&e))?;
        if let Some((_, skipped)) = &mut open {
            if let Some(whole) = skipped.read(&resolved.event, resolved.span.end)? {
                let (mut entry, _) = open.take().expect("an open entry");
                entry.span = whole;
                entries.push(entry);
                depth -= 1;
            }
            continue;
        }
        let (e, is_start) = match &resolved.event {
            Event::Eof => break,
            Event::Start(e) => (e, true),
            Event::Empty(e) => (e, false),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => continue,
        };
        if depth == 1
            && let Some(rule) =
                vocabulary.entry(resolved.namespace.as_deref(), e.local_name().into_inner())
        {
            let mut attributes = Vec::new();
            for attr in e.attributes() {
                let attr = attr.map_err(|e| malformed(&e))?;
                if attr.key.prefix().is_some() {
                    continue;
                }
                let Some(key) = rule
                    .attributes
                    .iter()
                    .find(|key| **key == attr.key.local_name().into_inner())
                else {
                    continue;
                };
                let value = attribute_value(&attr.value).map_err(|e| malformed(&e))?;
                let range = attribute_source(xml, &attr)?.value;
                attributes.push(EntryAttribute {
                    key,
                    value: value.into_owned(),
                    range,
                });
            }
            let entry = Entry {
                name: rule.name,
                span: resolved.span.clone(),
                attributes,
            };
            if is_start {
                open = Some((entry, Skipped::new(resolved.span.start)));
                depth += 1;
            } else {
                entries.push(entry);
            }
            continue;
        }
        if is_start {
            depth += 1;
        }
    }
    Ok(entries)
}

impl Vocabulary {
    /// Whether an element in `namespace` is in this vocabulary's: its own, or
    /// none, as a part that never declares it is read.
    fn owns(&self, namespace: Option<&str>) -> bool {
        namespace.is_none_or(|namespace| namespace == self.namespace)
    }

    /// The entry `local` in `namespace` with the attributes it may carry, or
    /// `None` when the root holds no such entry.
    fn entry(&self, namespace: Option<&str>, local: &str) -> Option<&'static EntryRule> {
        if !self.owns(namespace) {
            return None;
        }
        self.entries.iter().find(|rule| rule.name == local)
    }
}

/// An element the markup edit keeps: the root, or one of its entries with the
/// attributes it may carry.
#[derive(Clone, Copy)]
enum Kept {
    Root,
    Entry(&'static [&'static str]),
}

/// The elements and attributes of a package part outside its [`Vocabulary`],
/// and its processing instructions.
pub(crate) struct PackageMarkup(pub(crate) &'static Vocabulary);

impl Edit for PackageMarkup {
    fn content(&self) -> Option<ContentKind> {
        Some(ContentKind::ApplicationData)
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        let vocabulary = self.0;
        let mut reader = SpannedReader::new_ns(raw);
        let mut cuts: Vec<Cut<&str>> = Vec::new();
        let mut open: Vec<Kept> = Vec::new();
        let mut removing: Option<Skipped> = None;
        let mut seen_root = false;
        loop {
            let resolved = reader.read_resolved_event().map_err(malformed_xml)?;
            refuse_doctype(&resolved.event)?;
            if Skipped::skip(&mut removing, &resolved.event, resolved.span.end, &mut cuts)? {
                continue;
            }
            match resolved.event {
                // The part is its root element, whole.
                Event::Eof if !seen_root => {
                    return Err(malformed_xml("a part without a root element"));
                }
                Event::Eof if !open.is_empty() => return Err(malformed_xml("unclosed element")),
                Event::Eof => break,
                Event::PI(_) => cuts.push(Cut::remove(resolved.span)),
                Event::Start(ref e) | Event::Empty(ref e) => {
                    let is_start = matches!(resolved.event, Event::Start(_));
                    let local = e.local_name().into_inner();
                    let kept = match open.last() {
                        None if seen_root => {
                            return Err(malformed_xml("a second root element"));
                        }
                        None if vocabulary.owns(resolved.namespace.as_deref())
                            && local == vocabulary.root =>
                        {
                            seen_root = true;
                            Kept::Root
                        }
                        None => {
                            return Err(malformed_xml(format_args!(
                                "the root element is not `{}`",
                                vocabulary.root
                            )));
                        }
                        Some(Kept::Root) => {
                            match vocabulary.entry(resolved.namespace.as_deref(), local) {
                                Some(rule) => Kept::Entry(rule.attributes),
                                None => {
                                    removing = Skipped::begin(resolved.span, is_start, &mut cuts);
                                    continue;
                                }
                            }
                        }
                        // An entry holds nothing.
                        Some(Kept::Entry(_)) => {
                            removing = Skipped::begin(resolved.span, is_start, &mut cuts);
                            continue;
                        }
                    };
                    let allowed = match kept {
                        Kept::Root => &[][..],
                        Kept::Entry(attributes) => attributes,
                    };
                    cuts.extend(attribute_cuts(raw, e, allowed)?);
                    if is_start {
                        open.push(kept);
                    }
                }
                Event::End(_) => {
                    open.pop();
                }
                _ => {}
            }
        }
        let count = cuts.len();
        Ok(Edited::from_cuts(raw, cuts, count))
    }
}

/// The cut of every attribute of `e` but a namespace declaration or an
/// unqualified one named in `allowed`, each with its leading whitespace.
fn attribute_cuts<'r>(
    raw: &'r str,
    e: &BytesStart<'_>,
    allowed: &[&str],
) -> Result<Vec<Cut<&'r str>>> {
    let mut cuts = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(malformed_xml)?;
        let key = attr.key;
        let kept = key.as_namespace_binding().is_some()
            || (key.prefix().is_none()
                && allowed
                    .iter()
                    .any(|name| *name == key.local_name().into_inner()));
        if kept {
            continue;
        }
        cuts.push(Cut::remove(attribute_extent(raw, &attr)?.whole));
    }
    Ok(cuts)
}

/// The text of a package part, which holds none: every non-blank text, CDATA
/// section, and character or entity reference.
pub(crate) struct PackageText;

impl Edit for PackageText {
    fn content(&self) -> Option<ContentKind> {
        Some(ContentKind::Undisplayed)
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        Edited::cutting_events(raw, |event| match event {
            Event::Text(text) => !text.bytes().all(|byte| byte.is_ascii_whitespace()),
            Event::CData(_) | Event::GeneralRef(_) => true,
            _ => false,
        })
    }
}

#[cfg(test)]
mod tests;
