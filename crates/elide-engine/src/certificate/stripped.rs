//! The hidden content a certificate shows stripped, counted by item.

#[cfg(feature = "schema")]
use std::borrow::Cow;

use elide_core::redaction::{HiddenContent, HiddenContentKind};
#[cfg(feature = "schema")]
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[cfg(doc)]
use crate::report::StrippedItem;

/// How much of one kind of hidden content was stripped.
///
/// It serializes as `{ kind, item, count }`, the item's
/// [kind](HiddenContent::kind) beside it, as the report's
/// [`StrippedItem`] does, but with no part: the certificate names only parts
/// its recipient can already see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stripped {
    /// The item stripped.
    pub content: HiddenContent,
    /// How many were stripped, across every part.
    pub count: usize,
}

impl Serialize for Stripped {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire {
            kind: HiddenContentKind,
            item: HiddenContent,
            count: usize,
        }
        Wire {
            kind: self.content.kind(),
            item: self.content,
            count: self.count,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Stripped {
    /// Deserialize from `{ kind, item, count }`, refusing a `kind` that is not
    /// the item's.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            kind: HiddenContentKind,
            item: HiddenContent,
            count: usize,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.kind != wire.item.kind() {
            return Err(D::Error::custom(format!(
                "stripped item kind `{:?}` is not the kind of `{:?}`",
                wire.kind, wire.item
            )));
        }
        Ok(Self {
            content: wire.item,
            count: wire.count,
        })
    }
}

#[cfg(feature = "schema")]
impl JsonSchema for Stripped {
    fn schema_name() -> Cow<'static, str> {
        "Stripped".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::Stripped").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "properties": {
                "kind": generator.subschema_for::<HiddenContentKind>(),
                "item": generator.subschema_for::<HiddenContent>(),
                "count": { "type": "integer", "minimum": 1 },
            },
            "required": ["kind", "item", "count"],
        })
    }
}
