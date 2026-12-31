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
    /// The value the parent tree keys to each `/StructParents` key looked up,
    /// `None` for one it has none for.
    parents: HashMap<i64, Option<&'a Object>>,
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
            parents: HashMap::new(),
        }
    }

    /// The block the marked content `mcid` of the content whose
    /// `/StructParents` is `parents` is part of, if the tree places it in one.
    pub(super) fn block(&mut self, parents: i64, mcid: i64) -> Option<Block> {
        let parent = match self.parents.get(&parents) {
            Some(&parent) => parent,
            None => {
                let parent = self.parent(parents);
                self.parents.insert(parents, parent);
                parent
            }
        };
        let elements = self.source.resolve_array(parent?)?;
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

    /// The value the parent tree keys to `key` (7.9.7), found by descending
    /// the kids whose `/Limits` hold it.
    fn parent(&self, key: i64) -> Option<&'a Object> {
        let mut nodes = vec![(self.parent_tree?, 0)];
        let mut visited = HashSet::new();
        while let Some((node, depth)) = nodes.pop() {
            if depth > MAX_DEPTH || node.as_reference().is_ok_and(|id| !visited.insert(id)) {
                continue;
            }
            let Some(dict) = self.source.resolve_dict(node) else {
                continue;
            };
            if let Some(nums) = dict.resolved_array(self.source, b"Nums") {
                let (pairs, _) = nums.as_chunks::<2>();
                if let Some([_, value]) = pairs.iter().find(|[k, _]| k.as_i64().ok() == Some(key)) {
                    return Some(value);
                }
            }
            if let Some(kids) = dict.resolved_array(self.source, b"Kids") {
                nodes.extend(
                    kids.iter()
                        .filter(|kid| self.holds(kid, key))
                        .map(|kid| (kid, depth + 1)),
                );
            }
        }
        None
    }

    /// Whether the number-tree node `kid` may hold `key`: its `/Limits` do, or
    /// it has none to say.
    fn holds(&self, kid: &Object, key: i64) -> bool {
        let limits = self
            .source
            .resolve_dict(kid)
            .and_then(|kid| kid.resolved_array(self.source, b"Limits"));
        match limits.map(Vec::as_slice) {
            Some([low, high]) => match (low.as_i64(), high.as_i64()) {
                (Ok(low), Ok(high)) => (low..=high).contains(&key),
                _ => true,
            },
            _ => true,
        }
    }

    /// The block the content of `element` is part of: the nearest block or
    /// cell from it up, through inline elements, a cell when it or an element
    /// above it is one.
    fn ancestry(&mut self, element: ObjectId) -> Option<Block> {
        let mut block = None;
        let mut cell = false;
        let mut at = element;
        let mut visited = HashSet::new();
        for _ in 0..MAX_DEPTH {
            if !visited.insert(at) {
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
                .and_then(|map| map.get(current).ok())
                .and_then(|mapped| mapped.as_name().ok())
                .filter(|&mapped| mapped != current);
        }
        Role::Grouping
    }
}

#[cfg(test)]
mod tests {
    use lopdf::{Document, Object, ObjectId, dictionary};

    use super::Structure;
    use crate::pdf::Block;

    /// A document whose structure tree holds, under its root, a `Sect` of a
    /// table row of two `Cell`s (role-mapped to `TD`) and a `P` holding a
    /// `Span`, its parent tree split into two kids by their `/Limits`.
    /// Marked content 0 and 1 are the cells', 2 the span's and 3 the
    /// section's own.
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
        let empty = doc.add_object(dictionary! { "Limits" => vec![0.into(), 0.into()], "Nums" => vec![0.into(), Object::Array(vec![])] });
        let page = doc.add_object(dictionary! {
            "Limits" => vec![4.into(), 4.into()],
            "Nums" => vec![
                4.into(),
                vec![first.into(), second.into(), span.into(), sect.into()].into(),
            ],
        });
        doc.objects.insert(
            root,
            dictionary! {
                "Type" => "StructTreeRoot",
                "K" => sect,
                "ParentTree" => dictionary! { "Kids" => vec![empty.into(), page.into()] },
                "RoleMap" => dictionary! { "Cell" => "TableCell", "TableCell" => "TD" },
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
        assert_eq!(
            span,
            Block {
                id: span.id,
                cell: false
            }
        );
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
}
