//! The package layer: the zip container, its parts, and how they are typed and
//! connected.

pub(crate) mod archive;
pub(crate) mod content_types;
pub(crate) mod index;
pub(crate) mod kind;
pub(crate) mod package_xml;
pub(super) mod part;
pub(crate) mod relationships;
pub(super) mod store;
