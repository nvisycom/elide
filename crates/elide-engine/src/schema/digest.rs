//! [`Stored`]: a value a [`Schema`] reads back against its digest.
//!
//! The digest is the one it had when it was written (a report, applied or not,
//! a review, an artifact set, or a downstream value). Also the fields that
//! digest covers.

use elide_core::Result;
use elide_core::audit::{AuditDigest, AuditHash, AuditHasher};
#[cfg(feature = "schema")]
use schemars::{Schema as Json, SchemaGenerator};
use serde::Deserializer;

use super::Schema;
use crate::PartId;

/// Fold `parts` into `hasher`, each a part's path, its modality, and what the
/// digest covers of it: their count, then each in path order, so the order the
/// parts were held in does not count.
pub(super) fn write_parts<'a, B: AuditHash + ?Sized + 'a>(
    hasher: &mut AuditHasher,
    parts: impl IntoIterator<Item = (&'a PartId, &'static str, &'a B)>,
) {
    let mut parts: Vec<_> = parts.into_iter().collect();
    parts.sort_unstable_by_key(|(id, ..)| *id);
    hasher.write(&parts.len());
    for (id, modality, body) in parts {
        hasher.write(id).write(modality).write(body);
    }
}

/// The digest of `value`, by its kind's name and then its fields.
///
/// Its [`NAME`] comes first, so no two kinds of value digest alike, then its
/// [`digest_fields`].
///
/// What [`Schema::read`] checks a value against, so it is no method a type
/// could override.
///
/// [`NAME`]: Stored::NAME
/// [`digest_fields`]: Stored::digest_fields
#[must_use]
pub fn digest<T: Stored>(value: &T) -> AuditDigest {
    let mut hasher = AuditHasher::new();
    hasher.write(T::NAME);
    value.digest_fields(&mut hasher);
    hasher.finish()
}

/// A value a [`Schema`] reads back, checked against its digest.
///
/// elide's own are the [`Report`], the [`AppliedReport`], the [`Review`], and
/// the [`Artifacts`]. A downstream type implements it to be read through the
/// same [`Schema::read`], under the registry the host reads everything else
/// with: a value holding a report reads it through the registry it is handed
/// ([`Schema::read_unchecked`]), and its digest covers the report's
/// [`digest`][crate::report::Report::digest]. [`StoredSchema`] describes its
/// wire form.
///
/// # The digest contract
///
/// A value's [`digest`] is over [`NAME`], then what [`digest_fields`] writes.
/// Each field must come out of the same value the same way every time, and
/// out of the value read back as out of the one written: the digest a value
/// was written with is what it is read back against, so a field that depends
/// on anything else (a map's iteration order) fails the read. Fields are
/// written as [`AuditHash`] values, which keeps floats out, as a float can
/// read back one step off.
///
/// - **A nested stored value** is written as its own [`digest`].
/// - **The name** is digested first, so no two kinds of value may share one.
///   elide's own names are bare (`report`, `review`); a downstream type's is
///   prefixed with its crate (`elide-runtime/audit`).
///
/// # Reading a nested value
///
/// A type that derives its `Deserialize` holds a nested value as a
/// [`SchemaPending`] and reads it with its [`read`], in a self-describing
/// format; a hand-written visitor reads it in place with [`Schema::seed`], in
/// any format.
///
/// ```
/// use elide_core::audit::AuditHasher;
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
///     fn digest_fields(&self, hasher: &mut AuditHasher) {
///         hasher.write(&self.source).write(&digest(&self.report));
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
/// [`AuditHash`]: elide_core::audit::AuditHash
/// [`SchemaPending`]: super::SchemaPending
/// [`read`]: super::SchemaPending::read
/// [crate::report::Report::digest]: crate::report::Report::digest
pub trait Stored: Sized {
    /// What the value is called in an error, and the first field of its digest.
    const NAME: &'static str;

    /// Fold the fields the value's digest covers into `hasher`, in a fixed
    /// order.
    fn digest_fields(&self, hasher: &mut AuditHasher);

    /// Parse the value through `registry`, without checking its digest.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`] for a payload that does not read as the value.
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
