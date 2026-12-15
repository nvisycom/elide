//! [`StoredSeed`] and [`SchemaPending`]: how a nested [`Stored`] value is read.
//!
//! A [`Stored`] value nested in another is read under the [`Schema`] the outer
//! one is read with.

use std::fmt;
use std::marker::PhantomData;

use elide_core::Result;
use serde::de::{DeserializeSeed, Deserializer, Error as _};
use serde::{Deserialize, Serialize, Serializer};
use serde_value::Value;

use super::{Schema, Stored};

/// Reads a [`Stored`] value through a [`Schema`], without checking its digest.
///
/// It is the step [`Schema::read`] runs, as a [`DeserializeSeed`] a
/// hand-written visitor reads a nested value with in place. Made by
/// [`Schema::seed`].
pub struct StoredSeed<'s, T> {
    registry: &'s Schema,
    value: PhantomData<fn() -> T>,
}

impl<'s, T> StoredSeed<'s, T> {
    pub(super) fn new(registry: &'s Schema) -> Self {
        Self {
            registry,
            value: PhantomData,
        }
    }
}

impl<'de, T: Stored> DeserializeSeed<'de> for StoredSeed<'_, T> {
    type Value = T;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        T::parse(self.registry, deserializer).map_err(D::Error::custom)
    }
}

/// A [`Stored`] value nested in another, held until its [`Schema`] is at hand.
///
/// It is [read] under the schema the outer value is read with: a field of a
/// type that derives [`Deserialize`], which has no schema to hand the value it
/// holds.
///
/// It holds the value in serde's own data model, read as the format describes
/// it, so the format must be self-describing (JSON, YAML, TOML, CBOR). In one
/// that is not (bincode, postcard), a hand-written visitor reads the value in
/// place with [`Schema::seed`] instead.
///
/// [read]: Self::read
pub struct SchemaPending<T> {
    value: Value,
    stored: PhantomData<fn() -> T>,
}

impl<T: Stored> SchemaPending<T> {
    /// The value, read under `schema` without checking its digest: the outer
    /// value's digest covers it.
    ///
    /// # Errors
    ///
    /// As [`Schema::read_unchecked`].
    pub fn read(self, schema: &Schema) -> Result<T> {
        schema.read_unchecked(self.value)
    }
}

impl<'de, T> Deserialize<'de> for SchemaPending<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            value: Value::deserialize(deserializer)?,
            stored: PhantomData,
        })
    }
}

impl<T> Serialize for SchemaPending<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(serializer)
    }
}

impl<T> fmt::Debug for SchemaPending<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SchemaPending").finish_non_exhaustive()
    }
}
