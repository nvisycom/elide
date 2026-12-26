//! Writing redacted document properties back.
//!
//! They are written into the document information dictionary, the XMP packet,
//! and the catalog's `/Lang`.

use std::collections::HashMap;

use elide_core::{Error, Result};
use lopdf::{Object, text_string};

use super::xmp::Packet;
use super::{PropertyKey, packet_stream};
use crate::pdf::Edit;
use crate::pdf::reader::DocumentExt;

/// Apply a [`PropertyRedaction`] of `edits` to `edit`, its XMP values
/// rewritten in `packet`.
///
/// [`PropertyRedaction`]: super::PropertyRedaction
pub(super) fn apply(
    edit: &mut Edit,
    edits: &[(PropertyKey, Option<String>)],
    packet: Option<&Packet>,
) -> Result<()> {
    let mut info = Vec::new();
    let mut xmp = HashMap::new();
    for (key, value) in edits {
        let value = value.as_deref();
        match key {
            PropertyKey::Info(key) => info.push((key.as_str(), value)),
            PropertyKey::Xmp(path) => {
                xmp.insert(path.as_str(), value);
            }
            PropertyKey::Lang => {
                let catalog = edit.doc_mut().required_catalog_mut()?;
                match value {
                    Some(value) => catalog.set("Lang", text_string(value)),
                    None => {
                        catalog.remove(b"Lang");
                    }
                }
            }
        }
    }
    if !info.is_empty() {
        apply_info(edit, &info)?;
    }
    if !xmp.is_empty() {
        apply_xmp(edit, packet, xmp)?;
    }
    Ok(())
}

/// Rewrite each document information entry of `edits`, removing one given no
/// text, and the dictionary when that leaves it empty.
fn apply_info(edit: &mut Edit, edits: &[(&str, Option<&str>)]) -> Result<()> {
    let doc = edit.doc_mut();
    let unknown = || Error::redaction("the document has no such document information entry");
    let id = doc
        .trailer
        .get(b"Info")
        .and_then(Object::as_reference)
        .map_err(|_| unknown())?;
    let info = doc.get_dictionary_mut(id).map_err(|_| unknown())?;
    for &(key, value) in edits {
        if !info.has(key.as_bytes()) {
            return Err(unknown());
        }
        match value {
            Some(value) => info.set(key, text_string(value)),
            None => {
                info.remove(key.as_bytes());
            }
        }
    }
    if info.is_empty() {
        doc.trailer.remove(b"Info");
        doc.objects.remove(&id);
    }
    Ok(())
}

/// Rewrite each value of `packet` `edits` names, by path, removing one given
/// no text, and write the packet back, refused when it is then past what is
/// read.
fn apply_xmp(
    edit: &mut Edit,
    packet: Option<&Packet>,
    mut edits: HashMap<&str, Option<&str>>,
) -> Result<()> {
    let mut packet = packet
        .cloned()
        .ok_or_else(|| Error::redaction("the document has no XMP packet to redact"))?;
    packet.retain(|leaf, value| match edits.remove(leaf.path) {
        Some(None) => false,
        Some(Some(new)) => {
            new.clone_into(value);
            true
        }
        None => true,
    });
    if !edits.is_empty() {
        return Err(Error::redaction("the XMP packet has no such value"));
    }
    let bytes = packet.write().ok_or_else(|| {
        Error::redaction("the redacted XMP packet is larger than a packet is read to")
    })?;
    let doc = edit.doc_mut();
    let id = doc
        .required_catalog()?
        .get(b"Metadata")
        .and_then(Object::as_reference)
        .map_err(|_| Error::redaction("the XMP packet is not an object of its own"))?;
    doc.objects.insert(id, Object::Stream(packet_stream(bytes)));
    Ok(())
}
