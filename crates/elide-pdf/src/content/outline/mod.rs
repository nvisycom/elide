//! A PDF's document outline (its bookmarks), as the fields the codec surfaces.
//!
//! An outline is a tree of items, each a title, where it goes in the document,
//! and how it is shown (its colour and style, open or closed). Each title is
//! one field, named by the item's place in the tree (`Outline/2/1`, the first
//! child of the second top-level item). An item whose title is redacted to
//! nothing is removed, its children taking its place.
//!
//! The rebuild reads the outline into [`Outline`]s and writes them afresh
//! ([`write()`]); a redaction edits them and writes them again.

mod redact;

use std::fmt::Write;

use elide_core::Result;
use lopdf::{Dictionary, Document, Object, ObjectId, dictionary, text_string};

use crate::pdf::{Edit, Redact};

/// One outline item: its title, where it goes, how it is shown, and the items
/// under it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outline {
    /// The title shown.
    pub(crate) title: String,
    /// The explicit destination it goes to, on a page of the document.
    pub(crate) dest: Option<Object>,
    /// The colour its title is shown in (`/C`).
    pub(crate) color: Option<Object>,
    /// The style its title is shown in (`/F`).
    pub(crate) flags: Option<i64>,
    /// Whether its children are shown.
    pub(crate) open: bool,
    /// The items under it.
    pub(crate) children: Vec<Outline>,
}

/// An outline item's place in the tree: its index among its siblings at each
/// level, from the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutlinePath(pub(crate) Vec<usize>);

impl OutlinePath {
    /// The item's id: `Outline/<n>/<n>...`, each index counted from 1.
    pub(crate) fn id(&self) -> String {
        let mut id = String::from("Outline");
        for index in &self.0 {
            let _ = write!(id, "/{}", index + 1);
        }
        id
    }
}

/// Every title of `items`, depth first, with its item's place.
pub(crate) fn titles(items: &[Outline]) -> Vec<(OutlinePath, String)> {
    fn collect(items: &[Outline], at: &mut Vec<usize>, out: &mut Vec<(OutlinePath, String)>) {
        for (index, item) in items.iter().enumerate() {
            at.push(index);
            out.push((OutlinePath(at.clone()), item.title.clone()));
            collect(&item.children, at, out);
            at.pop();
        }
    }
    let mut titles = Vec::new();
    collect(items, &mut Vec::new(), &mut titles);
    titles
}

/// Rewrite each title of `items`, the outline the document holds, that
/// `edits` names, and write the outline back.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] for an edit naming an item the outline does not
/// have.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
pub(crate) struct OutlineRedaction<'a> {
    pub(crate) items: &'a [Outline],
    pub(crate) edits: &'a [(OutlinePath, String)],
}

impl Redact for OutlineRedaction<'_> {
    fn redact(self, edit: &mut Edit) -> Result<()> {
        redact::apply(edit, self.items, self.edits)
    }
}

/// Write `items` into `doc` as an outline, returning its root's id, or `None`
/// when none is titled. An item titled nothing is left out, its children
/// taking its place.
pub(crate) fn write(doc: &mut Document, items: &[Outline]) -> Option<ObjectId> {
    let items = titled(items);
    if items.is_empty() {
        return None;
    }
    let root = doc.new_object_id();
    let (first, last) = write_items(doc, root, &items);
    let count = shown(&items) as i64;
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines",
            "First" => first,
            "Last" => last,
            "Count" => count,
        }),
    );
    Some(root)
}

/// The items of `items` written in their place: each titled one, and the
/// titled items under one titled nothing.
fn titled(items: &[Outline]) -> Vec<&Outline> {
    fn collect<'a>(items: &'a [Outline], out: &mut Vec<&'a Outline>) {
        for item in items {
            if item.title.is_empty() {
                collect(&item.children, out);
            } else {
                out.push(item);
            }
        }
    }
    let mut out = Vec::with_capacity(items.len());
    collect(items, &mut out);
    out
}

/// Write the titled `items` under `parent`, returning the first's and the
/// last's ids.
fn write_items(doc: &mut Document, parent: ObjectId, items: &[&Outline]) -> (ObjectId, ObjectId) {
    let ids: Vec<ObjectId> = items.iter().map(|_| doc.new_object_id()).collect();
    for (index, item) in items.iter().enumerate() {
        let mut dict = dictionary! {
            "Title" => text_string(&item.title),
            "Parent" => parent,
        };
        if index > 0 {
            dict.set("Prev", ids[index - 1]);
        }
        if let Some(&next) = ids.get(index + 1) {
            dict.set("Next", next);
        }
        let children = titled(&item.children);
        if !children.is_empty() {
            let (first, last) = write_items(doc, ids[index], &children);
            dict.set("First", first);
            dict.set("Last", last);
            let count = shown(&children) as i64;
            dict.set("Count", if item.open { count } else { -count });
        }
        set_shown(&mut dict, item);
        doc.objects.insert(ids[index], Object::Dictionary(dict));
    }
    (ids[0], ids[ids.len() - 1])
}

/// Set on `dict` where `item` goes and how it is shown.
fn set_shown(dict: &mut Dictionary, item: &Outline) {
    if let Some(dest) = &item.dest {
        dict.set("Dest", dest.clone());
    }
    if let Some(color) = &item.color {
        dict.set("C", color.clone());
    }
    if let Some(flags) = item.flags {
        dict.set("F", flags);
    }
}

/// How many of the titled `items` and their descendants are shown when the
/// item holding them is open: each of them, and the descendants of each open
/// one.
fn shown(items: &[&Outline]) -> usize {
    items
        .iter()
        .map(|item| {
            1 + if item.open {
                shown(&titled(&item.children))
            } else {
                0
            }
        })
        .sum()
}
