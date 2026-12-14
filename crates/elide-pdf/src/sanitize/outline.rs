//! The document outline, copied and written afresh.
//!
//! Each item is reduced to its title, where it goes in the document, and how it
//! is shown.
//!
//! An item whose title is not text is left out, recorded as navigation, its
//! children taking its place; one titled nothing is left out, what it does
//! besides (its action, and any entry not written) recorded as it is. An
//! item that goes outside the document (or runs anything) keeps its place but
//! not its action, recorded as what it was; one whose destination is on no
//! copied page keeps its place but not the destination, recorded as a link,
//! and a colour or style that is not one is left behind, recorded as
//! navigation. An item the walk cannot reach (not a dictionary, reached twice,
//! nested too deep, or past [`MAX_ITEMS`]) is left out with what is under it,
//! recorded as navigation.

use std::collections::HashSet;

use elide_core::Result;
use elide_core::content::ContentClass;
use lopdf::{Dictionary, Object, ObjectId};

use super::links::go_to;
use super::{Builder, MAX_NESTING};
use crate::content::outline::{self, Outline};
use crate::pdf::reader::{DictionaryExt, DocumentExt};

/// The most outline items read.
pub(super) const MAX_ITEMS: usize = 1 << 16;

/// The outline item entries the rebuild writes itself.
const ITEM_KEYS: [&[u8]; 10] = [
    b"Title", b"Parent", b"Prev", b"Next", b"First", b"Last", b"Count", b"Dest", b"C", b"F",
];

/// The outline root entries the rebuild writes itself.
const ROOT_KEYS: [&[u8]; 4] = [b"Type", b"First", b"Last", b"Count"];

impl Builder<'_> {
    /// Copy the source's outline into the rebuild, keeping its items, and
    /// return its root's id, or `None` when it has no item to copy.
    ///
    /// # Errors
    ///
    /// As [`charge`].
    ///
    /// [`charge`]: Self::charge
    pub(super) fn outline(&mut self, catalog: &Dictionary) -> Result<Option<ObjectId>> {
        let source = self.source;
        let mut walk = Walk {
            seen: HashSet::new(),
            visited: 0,
        };
        let items = match catalog.resolved_dict(source, b"Outlines") {
            Some(root) => {
                for (key, _) in root {
                    if !ROOT_KEYS.contains(&key.as_slice()) {
                        self.drop_key(key);
                    }
                }
                match root.get(b"First") {
                    Ok(first) => self.outline_items(&mut walk, first, 0)?,
                    Err(_) => Vec::new(),
                }
            }
            None => {
                if catalog.has(b"Outlines") {
                    self.residue += 1;
                }
                Vec::new()
            }
        };
        let root = outline::write(&mut self.out, &items);
        self.kept.outline = Some(items);
        Ok(root)
    }

    /// The items from `first` on, through `/Next`, at `depth`, each with the
    /// items under it.
    ///
    /// # Errors
    ///
    /// As [`charge`].
    ///
    /// [`charge`]: Self::charge
    fn outline_items(
        &mut self,
        walk: &mut Walk,
        first: &Object,
        depth: usize,
    ) -> Result<Vec<Outline>> {
        let source = self.source;
        let mut items = Vec::new();
        let mut next = Some(first);
        while let Some(current) = next.take() {
            let fresh = match current.as_reference() {
                Ok(id) => walk.seen.insert(id),
                Err(_) => true,
            };
            walk.visited += 1;
            let dict = source.resolve_dict(current);
            let (Some(dict), true, true) = (
                dict,
                fresh,
                depth <= MAX_NESTING && walk.visited <= MAX_ITEMS,
            ) else {
                self.record(ContentClass::Navigation);
                break;
            };
            let children = match dict.get(b"First") {
                Ok(first) => self.outline_items(walk, first, depth + 1)?,
                Err(_) => Vec::new(),
            };
            match self.outline_item(dict)? {
                Some(item) => items.push(Outline { children, ..item }),
                None => items.extend(children),
            }
            next = dict.get(b"Next").ok();
        }
        Ok(items)
    }

    /// The outline item `dict` as copied, children aside, or `None` when it is
    /// left out.
    ///
    /// # Errors
    ///
    /// As [`charge`].
    ///
    /// [`charge`]: Self::charge
    fn outline_item(&mut self, dict: &Dictionary) -> Result<Option<Outline>> {
        let source = self.source;
        let Some(title) = dict.text(source, b"Title") else {
            self.record(ContentClass::Navigation);
            return Ok(None);
        };
        // An entry the rebuild does not write is left behind, and an item
        // titled nothing with all it does.
        for (key, _) in dict {
            if !ITEM_KEYS.contains(&key.as_slice()) && (key != b"A" || title.is_empty()) {
                self.drop_key(key);
            }
        }
        if title.is_empty() {
            return Ok(None);
        }
        self.charge(title.len())?;
        let action = dict.get(b"A").ok();
        let target = match (dict.get(b"Dest").ok(), action) {
            (Some(dest), _) => Some(dest),
            (None, Some(action)) => source
                .resolve_dict(action)
                .and_then(|action| go_to(source, action)),
            (None, None) => None,
        };
        // An action the item does not go by (it goes outside the document, or
        // runs anything) is left behind.
        if action.is_some() && (dict.has(b"Dest") || target.is_none()) {
            self.drop_key(b"A");
        }
        // A destination on no copied page (or not one at all) is left behind,
        // recorded as the link it was.
        let dest = target.and_then(|target| self.destination(target, 0));
        if target.is_some() && dest.is_none() {
            self.record(ContentClass::Link);
        }
        let color = dict.resolved(source, b"C").map(|color| {
            let rgb = source
                .resolve_numbers::<3>(color)
                .filter(|rgb| rgb.iter().all(|value| (0.0..=1.0).contains(value)))?;
            Some(Object::Array(
                rgb.map(|value| Object::Real(value as f32)).to_vec(),
            ))
        });
        let flags = dict
            .resolved(source, b"F")
            .map(|flags| flags.as_i64().ok().filter(|flags| (0..=3).contains(flags)));
        // A colour or style that is not one is left behind, recorded as the
        // part of the item it was.
        for invalid in [matches!(color, Some(None)), matches!(flags, Some(None))] {
            if invalid {
                self.record(ContentClass::Navigation);
            }
        }
        let open = dict
            .resolved(source, b"Count")
            .and_then(|count| count.as_i64().ok())
            .is_some_and(|count| count > 0);
        Ok(Some(Outline {
            title,
            dest,
            color: color.flatten(),
            flags: flags.flatten(),
            open,
            children: Vec::new(),
        }))
    }
}

/// The state of one outline walk.
struct Walk {
    /// The items reached, so an outline that loops back is read once.
    seen: HashSet<ObjectId>,
    /// The items reached, referenced or held in place: the rebuild writes each
    /// as its own object, so the bound counts them all alike.
    visited: usize,
}
