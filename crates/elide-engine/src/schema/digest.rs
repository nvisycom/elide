//! [`Stored`]: a report, applied or not, a review, or an artifact set,
//! which a [`Schema`](crate::schema::Schema) reads back against the digest it had
//! when it was written, and the fields that digest covers.

use elide_core::audit::AuditHash;

use crate::PartId;
use crate::report::StrippedItem;

/// The digest of `value`: of its fields, its type's name first.
pub(crate) fn digest<T: Stored>(value: &T) -> AuditHash {
    AuditHash::of_fields(fields(value))
}

/// The fields the digest of `value` covers: its type's name, so no two kinds
/// of value digest alike, then the value's own.
fn fields<T: Stored>(value: &T) -> Vec<Vec<u8>> {
    let mut fields = vec![T::NAME.as_bytes().to_vec()];
    fields.extend(value.digest_fields());
    fields
}

/// The digest fields of `parts`, each a part's path, its modality, and what the
/// digest covers of it: in path order, so the order the parts were held in does
/// not count, each part's path and fields counted, so no two lists of parts
/// encode alike.
pub(crate) fn part_fields<'a>(
    parts: impl IntoIterator<Item = (&'a PartId, &'static str, Vec<Vec<u8>>)>,
) -> Vec<Vec<u8>> {
    let mut parts: Vec<_> = parts.into_iter().collect();
    parts.sort_unstable_by_key(|(id, ..)| *id);
    let mut fields = Vec::new();
    for (id, modality, body) in parts {
        let segments: Vec<&str> = id.segments().collect();
        fields.push((segments.len() as u64).to_le_bytes().to_vec());
        fields.extend(segments.iter().map(|segment| segment.as_bytes().to_vec()));
        fields.push(modality.as_bytes().to_vec());
        fields.push((body.len() as u64).to_le_bytes().to_vec());
        fields.extend(body);
    }
    fields
}

/// The digest fields of a `stripped` section, after a marker no part's fields
/// start with, each item's part path, item, and count, in the section's order.
pub(crate) fn stripped_fields(stripped: impl IntoIterator<Item = StrippedItem>) -> Vec<Vec<u8>> {
    let mut fields = vec![b"hidden content stripped".to_vec()];
    for item in stripped {
        let segments: Vec<&str> = item.part.segments().collect();
        fields.push((segments.len() as u64).to_le_bytes().to_vec());
        fields.extend(segments.iter().map(|segment| segment.as_bytes().to_vec()));
        let name = match serde_value::to_value(item.content) {
            Ok(serde_value::Value::String(name)) => name,
            _ => unreachable!("hidden content serializes as its name"),
        };
        fields.push(name.into_bytes());
        fields.push((item.count as u64).to_le_bytes().to_vec());
    }
    fields
}

/// A value a [`Schema`](crate::schema::Schema) reads back, checked against its
/// digest.
///
/// That is a [`Report`], an [`AppliedReport`], a [`Review`], or an
/// [`Artifacts`].
///
/// Implemented only by those four.
///
/// [`Report`]: crate::report::Report
/// [`AppliedReport`]: crate::report::AppliedReport
/// [`Review`]: crate::review::Review
/// [`Artifacts`]: crate::report::Artifacts
pub trait Stored: private::Sealed {}

impl<T: private::Sealed> Stored for T {}

pub(crate) mod private {
    use elide_core::Result;
    #[cfg(feature = "schema")]
    use schemars::{Schema as Json, SchemaGenerator};
    use serde::Deserializer;

    use super::super::Schema;

    /// What a [`Stored`](super::Stored) provides: the fields its
    /// digest covers, and how a registry parses it. Implemented beside the
    /// registry's parsers.
    pub trait Sealed: Sized {
        /// What the value is called in an error.
        const NAME: &'static str;

        /// The fields the value's digest covers, in a canonical order.
        fn digest_fields(&self) -> Vec<Vec<u8>>;

        /// Parse the value through `registry`, without checking its digest.
        fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self>;

        /// The schema of the value's wire form, with a part arm for each
        /// modality `registry` reads.
        #[cfg(feature = "schema")]
        fn schema(registry: &Schema, generator: &mut SchemaGenerator) -> Json;
    }
}
