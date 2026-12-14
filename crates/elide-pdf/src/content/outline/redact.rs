//! Writing a redacted outline back.
//!
//! Each title is rewritten, and the outline is written afresh.

use elide_core::{Error, Result};

use super::{Outline, OutlinePath, write};
use crate::pdf::Edit;
use crate::pdf::reader::DocumentExt;

/// Apply an [`OutlineRedaction`] of `edits` to `items`, written into `edit`.
///
/// [`OutlineRedaction`]: super::OutlineRedaction
pub(super) fn apply(
    edit: &mut Edit,
    items: &[Outline],
    edits: &[(OutlinePath, String)],
) -> Result<()> {
    if edits.is_empty() {
        return Ok(());
    }
    let mut items = items.to_vec();
    for (path, title) in edits {
        let item = item_at(&mut items, &path.0)
            .ok_or_else(|| Error::redaction("the outline has no such item"))?;
        item.title.clone_from(title);
    }
    let doc = edit.doc_mut();
    let root = write(doc, &items);
    let catalog = doc.required_catalog_mut()?;
    match root {
        Some(root) => catalog.set("Outlines", root),
        None => {
            catalog.remove(b"Outlines");
        }
    }
    Ok(())
}

/// The item at `path` among `items`.
fn item_at<'a>(items: &'a mut [Outline], path: &[usize]) -> Option<&'a mut Outline> {
    let (&index, rest) = path.split_first()?;
    let item = items.get_mut(index)?;
    if rest.is_empty() {
        Some(item)
    } else {
        item_at(&mut item.children, rest)
    }
}
