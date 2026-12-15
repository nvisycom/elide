//! The content a certificate shows stripped, counted by class.

#[cfg(feature = "schema")]
use std::borrow::Cow;

#[cfg(feature = "schema")]
use elide_core::content::ContentCategory;
use elide_core::content::ContentClass;
#[cfg(feature = "schema")]
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::report::Classed;
#[cfg(doc)]
use crate::report::StrippedItem;

/// How many items of one class of content were stripped.
///
/// It serializes as `{ category, class, count }`, the class's [category]
/// beside it, as the report's [`StrippedItem`] does, but with no part: the
/// certificate names only parts its recipient can already see.
///
/// [category]: ContentClass::category
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stripped {
    /// The class stripped.
    pub class: ContentClass,
    /// How many items were stripped, across every part.
    pub count: usize,
}

impl Serialize for Stripped {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire {
            #[serde(flatten)]
            class: Classed,
            count: usize,
        }
        Wire {
            class: Classed(self.class),
            count: self.count,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Stripped {
    /// Deserialize from `{ category, class, count }`, refusing a `category`
    /// that is not the class's, or a count of zero.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(flatten)]
            class: Classed,
            count: usize,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.count == 0 {
            return Err(D::Error::custom(format!(
                "stripped class `{}` has no count",
                wire.class.0
            )));
        }
        Ok(Self {
            class: wire.class.0,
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
                "category": generator.subschema_for::<ContentCategory>(),
                "class": generator.subschema_for::<ContentClass>(),
                "count": { "type": "integer", "minimum": 1 },
            },
            "required": ["category", "class", "count"],
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_stripped_count_of_zero_is_refused() {
        let zero = json!({ "category": "collaboration", "class": "comment", "count": 0 });
        assert!(serde_json::from_value::<Stripped>(zero).is_err());
        let one = json!({ "category": "collaboration", "class": "comment", "count": 1 });
        assert_eq!(
            serde_json::from_value::<Stripped>(one).unwrap(),
            Stripped {
                class: ContentClass::Comment,
                count: 1,
            }
        );
    }
}
