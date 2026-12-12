//! The hidden content a certificate shows stripped, counted by item.

#[cfg(feature = "schema")]
use std::borrow::Cow;

use elide_core::redaction::HiddenContent;
#[cfg(feature = "schema")]
use elide_core::redaction::HiddenContentKind;
#[cfg(feature = "schema")]
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::report::Kinded;
#[cfg(doc)]
use crate::report::StrippedItem;

/// How much of one kind of hidden content was stripped.
///
/// It serializes as `{ kind, item, count }`, the item's
/// [kind] beside it, as the report's
/// [`StrippedItem`] does, but with no part: the certificate names only parts
/// its recipient can already see.
///
/// [kind]: HiddenContent::kind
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
            #[serde(flatten)]
            item: Kinded,
            count: usize,
        }
        Wire {
            item: Kinded(self.content),
            count: self.count,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Stripped {
    /// Deserialize from `{ kind, item, count }`, refusing a `kind` that is not
    /// the item's, or a count of zero.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(flatten)]
            item: Kinded,
            count: usize,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.count == 0 {
            return Err(D::Error::custom(format!(
                "stripped item `{:?}` has no count",
                wire.item.0
            )));
        }
        Ok(Self {
            content: wire.item.0,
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_stripped_count_of_zero_is_refused() {
        let zero = json!({ "kind": "collaboration", "item": "comment", "count": 0 });
        assert!(serde_json::from_value::<Stripped>(zero).is_err());
        let one = json!({ "kind": "collaboration", "item": "comment", "count": 1 });
        assert_eq!(
            serde_json::from_value::<Stripped>(one).unwrap(),
            Stripped {
                content: HiddenContent::Comment,
                count: 1,
            }
        );
    }
}
