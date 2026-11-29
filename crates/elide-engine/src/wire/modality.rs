//! [`WireModality`]: what a modality needs to cross a process boundary.

use elide_core::modality::Modality;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// A [`Modality`] whose parts can be written to the wire and read back from it.
///
/// A [`Restorer`](crate::Restorer) and an [`Orchestrator`](crate::Orchestrator)
/// register only such a modality. Its locations and its artifact serialize. With the `schema` feature they,
/// and the modality marker, also derive a JSON schema, so a registry
/// describes the parts it reads. Implemented for every modality that
/// qualifies; a modality crate derives `JsonSchema` behind its own `schema`
/// feature to keep qualifying when this one is on.
#[cfg(not(feature = "schema"))]
pub trait WireModality:
    Modality<Location: Serialize + DeserializeOwned, Artifact: Serialize + DeserializeOwned>
{
}

#[cfg(not(feature = "schema"))]
impl<M> WireModality for M where
    M: Modality<Location: Serialize + DeserializeOwned, Artifact: Serialize + DeserializeOwned>
{
}

/// A [`Modality`] whose parts can be written to the wire and read back from it.
///
/// A [`Restorer`](crate::Restorer) and an [`Orchestrator`](crate::Orchestrator)
/// register only such a modality. Its locations and its artifact serialize. With the `schema` feature they,
/// and the modality marker, also derive a JSON schema, so a registry
/// describes the parts it reads. Implemented for every modality that
/// qualifies; a modality crate derives `JsonSchema` behind its own `schema`
/// feature to keep qualifying when this one is on.
#[cfg(feature = "schema")]
pub trait WireModality:
    Modality<
        Location: Serialize + DeserializeOwned + JsonSchema,
        Artifact: Serialize + DeserializeOwned + JsonSchema,
    > + JsonSchema
{
}

#[cfg(feature = "schema")]
impl<M> WireModality for M where
    M: Modality<
            Location: Serialize + DeserializeOwned + JsonSchema,
            Artifact: Serialize + DeserializeOwned + JsonSchema,
        > + JsonSchema
{
}
