//! [`Stored`]: a value a [`Schema`] reads back against the digest it had when
//! it was written (a report, applied or not, a review, an artifact set, or a
//! downstream value), and the fields that digest covers.

use elide_core::Result;
use elide_core::audit::AuditHash;
use elide_core::primitive::ComponentId;
#[cfg(feature = "schema")]
use schemars::{Schema as Json, SchemaGenerator};
use serde::Deserializer;

use super::Schema;
use crate::PartId;
use crate::report::{CharsetItem, Coverage, StrippedItem, WalkRecord};

/// The digest field of a count: a list's length, so no two lists encode alike.
fn count(len: usize) -> Vec<u8> {
    (len as u64).to_le_bytes().to_vec()
}

/// The digest fields of the part path `id`: its segment count, then each.
fn path_fields(id: &PartId) -> impl Iterator<Item = Vec<u8>> + '_ {
    let segments: Vec<&str> = id.segments().collect();
    std::iter::once(count(segments.len())).chain(
        segments
            .into_iter()
            .map(|segment| segment.as_bytes().to_vec()),
    )
}

/// The name a unit enum `value` serializes as, which a digest covers rather
/// than its discriminant.
fn wire_name(value: impl serde::Serialize) -> Vec<u8> {
    match serde_value::to_value(value) {
        Ok(serde_value::Value::String(name)) => name.into_bytes(),
        _ => unreachable!("a unit enum serializes as its name"),
    }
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
        fields.extend(path_fields(id));
        fields.push(modality.as_bytes().to_vec());
        fields.push(count(body.len()));
        fields.extend(body);
    }
    fields
}

/// The digest fields of a `stripped` section, after a marker no part's fields
/// start with, each item's part path, item, and count, in the section's order.
pub(crate) fn stripped_fields(stripped: impl IntoIterator<Item = StrippedItem>) -> Vec<Vec<u8>> {
    let mut fields = vec![b"hidden content stripped".to_vec()];
    for item in stripped {
        fields.extend(path_fields(&item.part));
        fields.push(wire_name(item.content));
        fields.push(count(item.count));
    }
    fields
}

/// The digest fields of what a walk saw beside the stripped and charsets
/// sections: the policy, the format, and the engine.
pub(crate) fn walk_fields(walk: &WalkRecord) -> Vec<Vec<u8>> {
    vec![
        walk.policy.metadata.name().as_bytes().to_vec(),
        walk.policy.collaboration.name().as_bytes().to_vec(),
        walk.format.as_bytes().to_vec(),
        walk.engine.as_bytes().to_vec(),
    ]
}

/// The digest fields of a charsets section: none when it is empty, so a report
/// whose text was all UTF-8 digests as one without the section (which is also
/// left out of the wire form then, unlike `stripped`); else, after a marker,
/// the count of its items, then each part's path, charset, and how it was
/// found.
pub(crate) fn charset_fields(charsets: impl IntoIterator<Item = CharsetItem>) -> Vec<Vec<u8>> {
    let charsets: Vec<CharsetItem> = charsets.into_iter().collect();
    if charsets.is_empty() {
        return Vec::new();
    }
    let mut fields = vec![b"charsets read".to_vec(), count(charsets.len())];
    for item in charsets {
        fields.extend(path_fields(&item.part));
        fields.push(item.charset.into_bytes());
        fields.push(wire_name(item.source));
    }
    fields
}

/// The digest fields of how far an analysis reached: each label in scope, each
/// modality analyzed with the recognizers and enrichers it ran, and each part
/// left unanalyzed with its modality, every list counted so no two encode
/// alike.
pub(crate) fn coverage_fields(coverage: &Coverage) -> Vec<Vec<u8>> {
    let component =
        |id: &ComponentId| [id.name.as_bytes().to_vec(), id.version.as_bytes().to_vec()];
    let mut fields = vec![count(coverage.in_scope.len())];
    fields.extend(
        coverage
            .in_scope
            .iter()
            .map(|label| label.as_str().as_bytes().to_vec()),
    );
    fields.push(count(coverage.analyzed.len()));
    for analyzed in &coverage.analyzed {
        fields.push(analyzed.modality.as_bytes().to_vec());
        fields.push(count(analyzed.recognizers.len()));
        fields.extend(analyzed.recognizers.iter().flat_map(component));
        fields.push(count(analyzed.enrichers.len()));
        fields.extend(analyzed.enrichers.iter().flat_map(component));
    }
    fields.push(count(coverage.unanalyzed.len()));
    for (part, modality) in &coverage.unanalyzed {
        fields.extend(path_fields(part));
        fields.push(modality.as_bytes().to_vec());
    }
    fields
}

/// The digest of `value`, by its kind's name and then its fields.
///
/// Its [`NAME`] comes first, so no two kinds of value digest
/// alike, then its [`digest_fields`].
///
/// What [`Schema::read`] checks a value against, so it is no method a type
/// could override.
///
/// [`NAME`]: Stored::NAME
/// [`digest_fields`]: Stored::digest_fields
#[must_use]
pub fn digest<T: Stored>(value: &T) -> AuditHash {
    let mut fields = vec![T::NAME.as_bytes().to_vec()];
    fields.extend(value.digest_fields());
    AuditHash::of_fields(fields)
}

/// A value a [`Schema`] reads back, checked against its digest.
///
/// elide's own are the [`Report`], the [`AppliedReport`], the [`Review`],
/// and the [`Artifacts`]. A downstream type implements it to be read through
/// the same [`Schema::read`], under the registry the host reads everything
/// else with: a value holding a report reads it through the registry it is
/// handed ([`Schema::read_unchecked`]), and its digest covers the report's
/// [`digest`][crate::report::Report::digest]. [`StoredSchema`] describes its
/// wire form.
///
/// # The digest contract
///
/// A value's [`digest`] is over [`NAME`], then
/// [`digest_fields`]. Each field must come out of the
/// same value the same way every time, and out of the value read back as out
/// of the one written: the digest a value was written with is what it is read
/// back against, so a field that depends on anything else (a map's iteration
/// order, a float's formatting) fails the read.
///
/// - **A nested stored value** is one field: its own [`digest`], as its
///   32 bytes.
/// - **The name** is digested first, so no two kinds of value may share one.
///   elide's own names are bare (`report`, `review`); a downstream type's is
///   prefixed with its crate (`elide-runtime/audit`).
///
/// # Reading a nested value
///
/// A type that derives its `Deserialize` holds a nested value as a
/// [`SchemaPending`] and reads it with its
/// [`read`], in a self-describing format; a
/// hand-written visitor reads it in place with [`Schema::seed`], in any
/// format.
///
/// ```
/// use elide_core::{Error, Result};
/// use elide_engine::report::Report;
/// use elide_engine::schema::{Schema, SchemaPending, Stored, digest};
/// use serde::{Deserialize, Deserializer};
///
/// /// A report, and the digest of the source it was made from.
/// struct Audit {
///     source: String,
///     report: Report,
/// }
///
/// #[derive(Deserialize)]
/// struct AuditWire {
///     source: String,
///     report: SchemaPending<Report>,
/// }
///
/// impl Stored for Audit {
///     const NAME: &'static str = "my-crate/audit";
///
///     fn digest_fields(&self) -> Vec<Vec<u8>> {
///         vec![
///             self.source.as_bytes().to_vec(),
///             digest(&self.report).as_bytes().to_vec(),
///         ]
///     }
///
///     fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self> {
///         let wire = AuditWire::deserialize(de).map_err(|e| Error::malformed(e.to_string()))?;
///         Ok(Self {
///             source: wire.source,
///             report: wire.report.read(registry)?,
///         })
///     }
/// }
/// ```
///
/// [`Report`]: crate::report::Report
/// [`AppliedReport`]: crate::report::AppliedReport
/// [`Review`]: crate::review::Review
/// [`Artifacts`]: crate::report::Artifacts
/// [`NAME`]: Self::NAME
/// [`digest_fields`]: Self::digest_fields
/// [`SchemaPending`]: super::SchemaPending
/// [`read`]: super::SchemaPending::read
/// [crate::report::Report::digest]: crate::report::Report::digest
pub trait Stored: Sized {
    /// What the value is called in an error, and the first field of its
    /// digest.
    const NAME: &'static str;

    /// The fields the value's digest covers, in a fixed order.
    fn digest_fields(&self) -> Vec<Vec<u8>>;

    /// Parse the value through `registry`, without checking its digest.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`] for a
    /// payload that does not read as the value.
    ///
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn parse<'de, D: Deserializer<'de>>(registry: &Schema, de: D) -> Result<Self>;
}

/// A [`Stored`] value whose wire form a [`Schema`] describes as JSON Schema.
///
/// It is read by [`Schema::json_schema`]. It is a trait of its own, so a type
/// that does not implement it stays [`Stored`] whichever features the build
/// turns on.
#[cfg(feature = "schema")]
#[cfg_attr(docsrs, doc(cfg(feature = "schema")))]
pub trait StoredSchema: Stored {
    /// The schema of the value's wire form under `registry`, with an arm for
    /// each modality it reads.
    fn schema(registry: &Schema, generator: &mut SchemaGenerator) -> Json;
}
