//! The document properties and the structure held among them, copied as the
//! [rebuild](super) lists.
//!
//! What is not copied is recorded as what it is: an entry that is not text, a
//! value that identifies the document or names a path or link, a thumbnail, a
//! packet value in a shape the packet model does not hold (as a property), and
//! a property the policy strips. A top-level packet item is recorded once for
//! each such class it holds.

use std::collections::HashSet;

use elide_core::Result;
use elide_core::content::ContentClass;
use elide_core::primitive::LanguageTag;
use lopdf::{Dictionary, Document, Object, ObjectId, decode_text_string, text_string};

use super::Builder;
use crate::content::properties::xmp::{Leaf, Packet};
use crate::content::properties::{
    Property, PropertyKey, info_name, packet_stream, xmp_class, xmp_label,
};
use crate::pdf::reader::{DictionaryExt, DocumentExt, StreamExt};

/// The most bytes an XMP packet is read to.
const MAX_PACKET_BYTES: usize = 1 << 22;

impl Builder<'_> {
    /// Copy into the trailer the source's document information dictionary:
    /// its entries that read as text and hold a property.
    ///
    /// # Errors
    ///
    /// As [`charge`].
    ///
    /// [`charge`]: Self::charge
    pub(super) fn info(&mut self) -> Result<()> {
        let source = self.source;
        let Some(info) = source.trailer.resolved_dict(source, b"Info") else {
            if source.trailer.has(b"Info") {
                self.record(ContentClass::Properties);
            }
            return Ok(());
        };
        let mut copy = Dictionary::new();
        for (key, value) in info {
            let Some((name, object, text)) = info_entry(source, key, value) else {
                self.record(ContentClass::Properties);
                continue;
            };
            let mirror = info_name(name);
            let leaf = Leaf {
                path: name,
                top: &mirror,
                item: name,
                name: &mirror,
            };
            match xmp_class(&leaf, &text) {
                Some(ContentClass::Properties) | None => {}
                Some(class) => {
                    self.record(class);
                    continue;
                }
            }
            self.charge(key.len() + object.as_str().map_or(0, <[u8]>::len))?;
            // An entry is copied as it is written.
            copy.set(key.clone(), object.clone());
            self.keep(Property {
                key: PropertyKey::Info(name.to_owned()),
                label: xmp_label(&mirror),
                value: text,
            });
        }
        if !copy.is_empty() {
            let id = self.out.add_object(copy);
            self.out.trailer.set("Info", id);
        }
        Ok(())
    }

    /// The source `catalog`'s XMP packet, written anew in its canonical form
    /// holding its structure and the properties kept, or `None` when it has
    /// none, nothing of it is kept, or it cannot be read (then recorded as a
    /// property).
    ///
    /// # Errors
    ///
    /// As [`charge`].
    ///
    /// [`charge`]: Self::charge
    pub(super) fn metadata(&mut self, catalog: &Dictionary) -> Result<Option<ObjectId>> {
        let source = self.source;
        let Ok(value) = catalog.get(b"Metadata") else {
            return Ok(None);
        };
        let Some((mut packet, left_out)) = read_packet(source, value) else {
            self.record(ContentClass::Properties);
            return Ok(None);
        };
        self.stripped
            .record(ContentClass::Properties, None, left_out);
        // Each top-level item is recorded once for each class it held: one
        // thumbnail, not one for each of its fields.
        let mut recorded = HashSet::new();
        let Self { kept, stripped, .. } = self;
        packet.retain(
            |leaf, value| match (xmp_class(leaf, value), &mut kept.properties) {
                (None, _) => true,
                (Some(ContentClass::Properties), Some(properties)) => {
                    properties.push(Property {
                        key: PropertyKey::Xmp(leaf.path.to_owned()),
                        value: value.clone(),
                        label: xmp_label(leaf.name),
                    });
                    true
                }
                (Some(class), _) => {
                    if recorded.insert((class, leaf.item.to_owned())) {
                        stripped.record(class, None, 1);
                    }
                    false
                }
            },
        );
        if packet.is_empty() {
            return Ok(None);
        }
        let bytes = packet.write();
        self.charge(bytes.len())?;
        self.kept.packet = Some(packet);
        Ok(Some(self.out.add_object(packet_stream(bytes))))
    }

    /// The source `catalog`'s language, to copy: a language tag, structure,
    /// as it is; any other text as a property, when they are kept, and
    /// otherwise recorded as one.
    ///
    /// # Errors
    ///
    /// As [`charge`].
    ///
    /// [`charge`]: Self::charge
    pub(super) fn language(&mut self, catalog: &Dictionary) -> Result<Option<Object>> {
        if !catalog.has(b"Lang") {
            return Ok(None);
        }
        let lang = catalog.text(self.source, b"Lang");
        let tag = lang
            .as_ref()
            .is_some_and(|lang| LanguageTag::parse(lang.clone()).is_ok());
        match lang {
            Some(lang) if tag || self.kept.properties.is_some() => {
                self.charge(lang.len())?;
                let copy = text_string(&lang);
                if !tag {
                    self.keep(Property {
                        key: PropertyKey::Lang,
                        value: lang,
                        label: None,
                    });
                }
                Ok(Some(copy))
            }
            _ => {
                self.record(ContentClass::Properties);
                Ok(None)
            }
        }
    }

    /// Surface `property`, kept.
    fn keep(&mut self, property: Property) {
        if let Some(properties) = &mut self.kept.properties {
            properties.push(property);
        }
    }
}

/// The document information entry `key` of `value`: its key, its value
/// resolved, and its text, when both read as text.
fn info_entry<'a>(
    doc: &'a Document,
    key: &'a [u8],
    value: &'a Object,
) -> Option<(&'a str, &'a Object, String)> {
    let key = str::from_utf8(key).ok()?;
    let object = doc.resolve(value)?;
    let text = decode_text_string(object).ok()?;
    Some((key, object, text))
}

/// The XMP packet the `/Metadata` entry `metadata` holds, and how many of its
/// properties it left out, when it is a stream that reads as one.
fn read_packet(doc: &Document, metadata: &Object) -> Option<(Packet, usize)> {
    let stream = doc.resolve(metadata)?.as_stream().ok()?;
    Packet::parse(&stream.decoded_within(MAX_PACKET_BYTES).ok()?).ok()
}
