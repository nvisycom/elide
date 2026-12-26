//! The document properties and the structure held among them, copied as the
//! [rebuild](super) lists.
//!
//! What is not copied is recorded as what it is: an entry that is not text, a
//! value that identifies the document or names a path or link, a thumbnail, a
//! packet value in a shape the packet model does not hold (as a property), and
//! a property the policy strips. A top-level packet item is recorded once for
//! each such kind it holds.

use std::collections::HashSet;

use elide_codec::extract::typed::FieldKind;
use elide_core::Result;
use elide_core::content::ContentKind;
use elide_core::primitive::LanguageTag;
use lopdf::{Dictionary, Document, Object, ObjectId, decode_text_string, text_string};

use super::Builder;
use crate::content::properties::date::PdfDate;
use crate::content::properties::xmp::{Leaf, MAX_PACKET_BYTES, Packet};
use crate::content::properties::{
    Property, PropertyKey, info_kind, info_name, packet_stream, xmp_field_kind, xmp_kind, xmp_label,
};
use crate::pdf::reader::{DictionaryExt, DocumentExt, StreamExt};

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
                self.record(ContentKind::Properties);
            }
            return Ok(());
        };
        let mut copy = Dictionary::new();
        for (key, value) in info {
            let Some(InfoEntry { name, object, text }) = InfoEntry::read(source, key, value) else {
                self.record(ContentKind::Properties);
                continue;
            };
            let mirror = info_name(name);
            let leaf = Leaf {
                path: name,
                top: &mirror,
                item: name,
                name: &mirror,
            };
            match xmp_kind(&leaf, &text) {
                Some(ContentKind::Properties) | None => {}
                Some(kind) => {
                    self.record(kind);
                    continue;
                }
            }
            self.charge(key.len() + object.as_str().map_or(0, <[u8]>::len))?;
            // An entry is copied as it is written.
            copy.set(key.clone(), object.clone());
            let kind = info_kind(name);
            // A date is surfaced as the ISO 8601 date it names.
            let value = match kind {
                FieldKind::Timestamp(_) => text
                    .parse::<PdfDate>()
                    .map_or(text, |date| date.0.to_string()),
                _ => text,
            };
            self.keep(Property {
                key: PropertyKey::Info(name.to_owned()),
                label: xmp_label(&mirror),
                value,
                kind,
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
    /// property). A packet written past what is read could not be read back,
    /// so it is left behind as one that cannot be read; the fields surfaced
    /// are those of the packet written.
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
            self.record(ContentKind::Properties);
            return Ok(None);
        };
        self.stripped
            .record(ContentKind::Properties, None, left_out);
        // Each top-level item is recorded once for each kind it held: one
        // thumbnail, not one for each of its fields.
        let mut recorded = HashSet::new();
        let keeps_properties = self.kept.properties.is_some();
        let stripped = &mut self.stripped;
        packet.retain(|leaf, value| match xmp_kind(leaf, value) {
            None => true,
            Some(ContentKind::Properties) if keeps_properties => true,
            Some(kind) => {
                if recorded.insert((kind, leaf.item.to_owned())) {
                    stripped.record(kind, None, 1);
                }
                false
            }
        });
        if packet.is_empty() {
            return Ok(None);
        }
        let Some(bytes) = packet.write() else {
            self.record(ContentKind::Properties);
            return Ok(None);
        };
        self.charge(bytes.len())?;
        // The fields are read off the packet as written, so their paths name
        // the items left, not the items read.
        if let Some(properties) = &mut self.kept.properties {
            packet.retain(|leaf, value| {
                if xmp_kind(leaf, value) == Some(ContentKind::Properties) {
                    properties.push(Property {
                        key: PropertyKey::Xmp(leaf.path.to_owned()),
                        value: value.clone(),
                        label: xmp_label(leaf.name),
                        kind: xmp_field_kind(leaf.name),
                    });
                }
                true
            });
        }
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
                        kind: FieldKind::Text,
                    });
                }
                Ok(Some(copy))
            }
            _ => {
                self.record(ContentKind::Properties);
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

/// A document information entry whose key and value both read as text.
struct InfoEntry<'a> {
    /// Its key.
    name: &'a str,
    /// Its value, resolved.
    object: &'a Object,
    /// The value's text.
    text: String,
}

impl<'a> InfoEntry<'a> {
    /// The entry `key` of `value` in `doc`, when both read as text.
    fn read(doc: &'a Document, key: &'a [u8], value: &'a Object) -> Option<Self> {
        let object = doc.resolve(value)?;
        Some(Self {
            name: str::from_utf8(key).ok()?,
            object,
            text: decode_text_string(object).ok()?,
        })
    }
}

/// The XMP packet the `/Metadata` entry `metadata` holds, and how many of its
/// properties it left out, when it is a stream that reads as one.
fn read_packet(doc: &Document, metadata: &Object) -> Option<(Packet, usize)> {
    let stream = doc.resolve(metadata)?.as_stream().ok()?;
    Packet::parse(&stream.decoded_within(MAX_PACKET_BYTES).ok()?).ok()
}
