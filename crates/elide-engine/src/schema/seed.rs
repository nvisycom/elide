//! [`StoredSeed`] and [`Deferred`]: how a [`Stored`] value nested in another
//! is read under the [`Schema`] the outer one is read with.

use std::fmt;
use std::marker::PhantomData;

use elide_core::Result;
use serde::de::{DeserializeSeed, Deserializer, Error as _};
use serde::{Deserialize, Serialize, Serializer};
use serde_value::Value;

use super::{Schema, Stored};

/// Reads a [`Stored`] value through a [`Schema`], without checking its
/// digest: the step [`Schema::read`] runs, as a [`DeserializeSeed`] a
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

/// A [`Stored`] value deserialized as it was written, to be read under a
/// [`Schema`] once one is at hand: a field of a type that derives
/// [`Deserialize`], which has no registry to hand a nested value.
///
/// It holds the value in serde's own data model, whatever the format, and
/// [`Schema::finish`] reads it from there. A visitor that can thread the
/// registry reads the value in place with [`Schema::seed`] instead.
pub struct Deferred<T> {
    value: Value,
    stored: PhantomData<fn() -> T>,
}

impl<T> Deferred<T> {
    pub(super) fn into_value(self) -> Value {
        self.value
    }
}

impl<'de, T> Deserialize<'de> for Deferred<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            value: Value::deserialize(deserializer)?,
            stored: PhantomData,
        })
    }
}

impl<T> Serialize for Deferred<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(serializer)
    }
}

impl<T> fmt::Debug for Deferred<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Deferred").finish_non_exhaustive()
    }
}
