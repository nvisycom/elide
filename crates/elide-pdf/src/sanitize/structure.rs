//! The source's structure tree (14.7), read for the block each tagged run of
//! a page's content is part of.
//!
//! A page's marked content is tied to the tree by its `/MCID`: the page's
//! `/StructParents` keys the tree's parent tree, a number tree, to the array of
//! the structure elements each identifier's content belongs to (14.7.5.4).
//! From that element up, the nearest paragraph, heading, list item part, or
//! table cell is its block; inline elements (a span, a link, a quote) are part
//! of the block they sit in. Content placed in a grouping element alone (a
//! section, a table row, the document) is in no block.
//!
//! The tree is read, never copied: the rebuild records what it says in the
//! [`Tags`] it hands the reader, and writes the content untagged.
//!
//! [`Tags`]: crate::pdf::Tags

use std::collections::{HashMap, HashSet};

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::pdf::Block;
use crate::pdf::reader::{DictionaryExt, DocumentExt};

/// How deep a number tree, a structure element's ancestry, or a chain of role
/// mappings is followed: a real one is a few levels deep, a cyclic or
/// adversarial one is not followed forever.
const MAX_DEPTH: usize = 64;

/// The standard structure types (14.8.4) of a block: text that flows within
/// it.
const BLOCKS: &[&[u8]] = &[
    b"P",
    b"H",
    b"H1",
    b"H2",
    b"H3",
    b"H4",
    b"H5",
    b"H6",
    b"Title",
    b"Caption",
    b"BlockQuote",
    b"LI",
    b"Lbl",
    b"LBody",
    b"TOCI",
    b"Note",
    b"FENote",
    b"Figure",
    b"Formula",
    b"Form",
];

/// The standard structure types of a table cell.
const CELLS: &[&[u8]] = &[b"TD", b"TH"];

/// The standard structure types of inline content, part of the block it sits
/// in, and of the elements of no structural meaning of their own.
const INLINE: &[&[u8]] = &[
    b"Span",
    b"Quote",
    b"Reference",
    b"BibEntry",
    b"Code",
    b"Link",
    b"Annot",
    b"Ruby",
    b"RB",
    b"RT",
    b"RP",
    b"Warichu",
    b"WT",
    b"WP",
    b"Em",
    b"Strong",
    b"Sub",
    b"NonStruct",
    b"Private",
];

/// What a structure type is, mapped to a standard one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Block,
    Cell,
    Inline,
    /// A grouping element (a section, a table, a row, the document), or a type
    /// no mapping makes standard.
    Grouping,
}

/// The source's structure tree, read as the rebuild needs it: its parent tree
/// and role map, and the block each element's content was found to be part
/// of, so each is read once.
pub(super) struct Structure<'a> {
    source: &'a Document,
    parent_tree: Option<&'a Object>,
    role_map: Option<&'a Dictionary>,
    /// The block each element's content is part of, by the element.
    blocks: HashMap<ObjectId, Option<Block>>,
    /// The number each block element is given, in the order first met.
    numbers: HashMap<ObjectId, u32>,
    /// The value the parent tree keys to each `/StructParents` key, indexed
    /// on the first lookup.
    parents: Option<HashMap<i64, &'a Object>>,
}

impl<'a> Structure<'a> {
    /// The structure tree of `source`, empty for an untagged document.
    pub(super) fn read(source: &'a Document) -> Self {
        let root = source
            .catalog()
            .ok()
            .and_then(|catalog| catalog.get(b"StructTreeRoot").ok())
            .and_then(|root| source.resolve_dict(root));
        Self {
            source,
            parent_tree: root.and_then(|root| root.get(b"ParentTree").ok()),
            role_map: root
                .and_then(|root| root.get(b"RoleMap").ok())
                .and_then(|map| source.resolve_dict(map)),
            blocks: HashMap::new(),
            numbers: HashMap::new(),
            parents: None,
        }
    }

    /// The block the marked content `mcid` of the content whose
    /// `/StructParents` is `parents` is part of, if the tree places it in one.
    pub(super) fn block(&mut self, parents: i64, mcid: i64) -> Option<Block> {
        let (source, tree) = (self.source, self.parent_tree);
        let parent = *self
            .parents
            .get_or_insert_with(|| tree.map(|tree| index(source, tree)).unwrap_or_default())
            .get(&parents)?;
        let elements = self.source.resolve_array(parent)?;
        let element = usize::try_from(mcid)
            .ok()
            .and_then(|index| elements.get(index))?
            .as_reference()
            .ok()?;
        if let Some(&block) = self.blocks.get(&element) {
            return block;
        }
        let block = self.ancestry(element);
        self.blocks.insert(element, block);
        block
    }

    /// The block the content of `element` is part of: the nearest block or
    /// cell from it up, through inline elements, a cell when it or an element
    /// above it is one. `None` for an ancestry deeper than [`MAX_DEPTH`],
    /// which can't say whether a cell holds it.
    fn ancestry(&mut self, element: ObjectId) -> Option<Block> {
        let mut block = None;
        let mut cell = false;
        let mut at = element;
        let mut visited = HashSet::new();
        loop {
            if visited.len() == MAX_DEPTH || !visited.insert(at) {
                return None;
            }
            let dict = self.source.get_dictionary(at).ok()?;
            match self.role(dict) {
                Role::Inline => {}
                Role::Block => {
                    block.get_or_insert(at);
                }
                Role::Cell => {
                    block.get_or_insert(at);
                    cell = true;
                }
                Role::Grouping if block.is_none() => return None,
                Role::Grouping => {}
            }
            match dict.get(b"P").ok().and_then(|p| p.as_reference().ok()) {
                Some(parent) if !self.is_root(parent) => at = parent,
                _ => break,
            }
        }
        let next = u32::try_from(self.numbers.len()).ok()?;
        let id = *self.numbers.entry(block?).or_insert(next);
        Some(Block { id, cell })
    }

    /// Whether `id` is the structure tree's root, not an element.
    fn is_root(&self, id: ObjectId) -> bool {
        self.source
            .get_dictionary(id)
            .is_ok_and(|dict| dict.is_type(self.source, b"StructTreeRoot"))
    }

    /// What the element `dict`'s structure type is, through the role map.
    fn role(&self, dict: &Dictionary) -> Role {
        let mut name = dict.name(self.source, b"S");
        for _ in 0..MAX_DEPTH {
            let Some(current) = name else {
                return Role::Grouping;
            };
            if CELLS.contains(&current) {
                return Role::Cell;
            }
            if BLOCKS.contains(&current) {
                return Role::Block;
            }
            if INLINE.contains(&current) {
                return Role::Inline;
            }
            name = self
                .role_map
                .and_then(|map| map.name(self.source, current))
                .filter(|&mapped| mapped != current);
        }
        Role::Grouping
    }
}

/// Every value the number tree `tree` keys (7.9.7), by its key: the first
/// found where a malformed tree keys one twice.
fn index<'a>(source: &'a Document, tree: &'a Object) -> HashMap<i64, &'a Object> {
    let mut values = HashMap::new();
    let mut nodes = vec![(tree, 0)];
    let mut visited = HashSet::new();
    while let Some((node, depth)) = nodes.pop() {
        if depth > MAX_DEPTH || node.as_reference().is_ok_and(|id| !visited.insert(id)) {
            continue;
        }
        let Some(dict) = source.resolve_dict(node) else {
            continue;
        };
        if let Some(nums) = dict.resolved_array(source, b"Nums") {
            let (pairs, _) = nums.as_chunks::<2>();
            for [key, value] in pairs {
                if let Ok(key) = key.as_i64() {
                    values.entry(key).or_insert(value);
                }
            }
        }
        if let Some(kids) = dict.resolved_array(source, b"Kids") {
            nodes.extend(kids.iter().rev().map(|kid| (kid, depth + 1)));
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use lopdf::{Document, Object, ObjectId, dictionary};

    use super::Structure;

    /// A document whose structure tree holds, under its root, a `Sect` of a
    /// table row of two `Cell`s (role-mapped, through an indirect name, to
    /// `TD`) and a `P` holding a `Span`, its parent tree split into two kids
    /// by their `/Limits`. Marked content 0 and 1 are the cells', 2 the
    /// span's, 3 the section's own and 4 the paragraph's own.
    fn tagged() -> Document {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let element = |doc: &mut Document, role: &str, parent: ObjectId| {
            doc.add_object(dictionary! { "Type" => "StructElem", "S" => role, "P" => parent })
        };
        let sect = element(&mut doc, "Sect", root);
        let row = element(&mut doc, "TR", sect);
        let first = element(&mut doc, "Cell", row);
        let second = element(&mut doc, "Cell", row);
        let paragraph = element(&mut doc, "P", sect);
        let span = element(&mut doc, "Span", paragraph);
        let cell = doc.add_object(Object::Name(b"TableCell".to_vec()));
        let empty = doc.add_object(dictionary! { "Limits" => vec![0.into(), 0.into()], "Nums" => vec![0.into(), Object::Array(vec![])] });
        let page = doc.add_object(dictionary! {
            "Limits" => vec![4.into(), 4.into()],
            "Nums" => vec![
                4.into(),
                vec![first.into(), second.into(), span.into(), sect.into(), paragraph.into()]
                    .into(),
            ],
        });
        doc.objects.insert(
            root,
            dictionary! {
                "Type" => "StructTreeRoot",
                "K" => sect,
                "ParentTree" => dictionary! { "Kids" => vec![empty.into(), page.into()] },
                "RoleMap" => dictionary! { "Cell" => cell, "TableCell" => "TD" },
            }
            .into(),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "StructTreeRoot" => root });
        doc.trailer.set("Root", catalog);
        doc
    }

    /// Each cell is a block of its own, through a chain of role mappings, and
    /// the span is part of the paragraph it sits in.
    #[test]
    fn content_is_in_the_block_it_is_tagged_in() {
        let doc = tagged();
        let mut structure = Structure::read(&doc);
        let first = structure.block(4, 0).unwrap();
        let second = structure.block(4, 1).unwrap();
        let span = structure.block(4, 2).unwrap();
        assert!(first.cell && second.cell);
        assert_ne!(first, second);
        assert!(!span.cell);
        assert_eq!(structure.block(4, 4), Some(span));
        assert_ne!(span, first);
        assert_eq!(structure.block(4, 2), Some(span));
    }

    /// Content a grouping element holds on its own, an identifier the parent
    /// tree doesn't list, and a document with no tree are in no block.
    #[test]
    fn content_outside_any_block_is_in_none() {
        let doc = tagged();
        let mut structure = Structure::read(&doc);
        assert_eq!(structure.block(4, 3), None);
        assert_eq!(structure.block(4, 9), None);
        assert_eq!(structure.block(7, 0), None);
        let untagged = Document::with_version("1.7");
        assert_eq!(Structure::read(&untagged).block(4, 0), None);
    }

    /// Content under more inline elements than [`MAX_DEPTH`] is in no block,
    /// as whether a cell holds it is past where the walk stops; the
    /// paragraph's own content, the cell in reach, is in the cell.
    ///
    /// [`MAX_DEPTH`]: super::MAX_DEPTH
    #[test]
    fn content_too_deep_to_place_is_in_none() {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let element = |doc: &mut Document, role: &str, parent: ObjectId| {
            doc.add_object(dictionary! { "Type" => "StructElem", "S" => role, "P" => parent })
        };
        let cell = element(&mut doc, "TD", root);
        let paragraph = element(&mut doc, "P", cell);
        let leaf =
            (1..super::MAX_DEPTH).fold(paragraph, |parent, _| element(&mut doc, "Span", parent));
        doc.objects.insert(
            root,
            dictionary! {
                "Type" => "StructTreeRoot",
                "ParentTree" => dictionary! {
                    "Nums" => vec![0.into(), vec![leaf.into(), paragraph.into()].into()],
                },
            }
            .into(),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "StructTreeRoot" => root });
        doc.trailer.set("Root", catalog);
        let mut structure = Structure::read(&doc);
        assert_eq!(structure.block(0, 0), None);
        assert!(structure.block(0, 1).is_some_and(|block| block.cell));
    }
}
