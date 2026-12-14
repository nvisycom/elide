//! [`SerdeModality`]: what a modality needs to cross a process boundary.

use elide_core::modality::Modality;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::EraseFlagged;

/// A [`Modality`] whose parts can be written to the wire and read back from it.
///
/// A [`Schema`] and an [`Orchestrator`] register only such a modality. Its
/// locations and its artifact serialize. With the `schema` feature they, and
/// the modality marker, also derive a JSON schema, so a registry describes the
/// parts it reads. It says how an orchestrator erases flagged hidden content
/// in it ([`EraseFlagged`]). Implemented for every modality that qualifies; a
/// modality crate derives `JsonSchema` behind its own `schema` feature to keep
/// qualifying when this one is on.
///
/// [`Schema`]: crate::schema::Schema
/// [`Orchestrator`]: crate::Orchestrator
#[cfg(not(feature = "schema"))]
pub trait SerdeModality:
    Modality<Location: Serialize + DeserializeOwned, Artifact: Serialize + DeserializeOwned>
    + EraseFlagged
{
}

#[cfg(not(feature = "schema"))]
impl<M> SerdeModality for M where
    M: Modality<Location: Serialize + DeserializeOwned, Artifact: Serialize + DeserializeOwned>
        + EraseFlagged
{
}

/// A [`Modality`] whose parts can be written to the wire and read back from it.
///
/// A [`Schema`] and an [`Orchestrator`] register only such a modality. Its
/// locations and its artifact serialize. With the `schema` feature they, and
/// the modality marker, also derive a JSON schema, so a registry describes the
/// parts it reads. It says how an orchestrator erases flagged hidden content
/// in it ([`EraseFlagged`]). Implemented for every modality that qualifies; a
/// modality crate derives `JsonSchema` behind its own `schema` feature to keep
/// qualifying when this one is on.
///
/// [`Schema`]: crate::schema::Schema
/// [`Orchestrator`]: crate::Orchestrator
#[cfg(feature = "schema")]
pub trait SerdeModality:
    Modality<
        Location: Serialize + DeserializeOwned + JsonSchema,
        Artifact: Serialize + DeserializeOwned + JsonSchema,
    > + JsonSchema
    + EraseFlagged
{
}

#[cfg(feature = "schema")]
impl<M> SerdeModality for M where
    M: Modality<
            Location: Serialize + DeserializeOwned + JsonSchema,
            Artifact: Serialize + DeserializeOwned + JsonSchema,
        > + JsonSchema
        + EraseFlagged
{
}
