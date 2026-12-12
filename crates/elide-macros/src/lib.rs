#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]

mod audit_hash;
mod backend;
mod component;
mod krate;

use proc_macro::TokenStream;
use syn::{DeriveInput, Error, parse_macro_input};

/// Derive `Component`: the identity a pipeline part records in the audit trail.
///
/// With no attribute, the id is the deriving crate's name and version. On the
/// struct, `#[component(name = "...", version = "...")]` sets either part (an
/// operator names its algorithm and versions it by hand). On a field,
/// `#[component(name)]` takes the name from that field, and
/// `#[component(delegate)]` forwards to the component the field holds.
#[proc_macro_derive(Component, attributes(component))]
pub fn derive_component(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    component::derive(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Derive `AuditHash`: the stable byte encoding an audit hash covers.
///
/// A struct writes each field in declaration order. An enum writes a tag byte,
/// then the variant's fields: the tag is the variant's
/// `#[audit_hash(tag = N)]`, else its explicit discriminant, else the tag of
/// the variant before it plus one, from `0`. A tag is an integer literal that
/// fits in a byte, and no two variants share one. A field marked
/// `#[audit_hash(skip)]` is left out. No bounds are added: every written
/// field's type must be `AuditHash` itself.
#[proc_macro_derive(AuditHash, attributes(audit_hash))]
pub fn derive_audit_hash(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    audit_hash::derive(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Derive `Request` for a backend request, which may carry a language.
///
/// The field marked `#[backend(language)]`, an `Option<LanguageTag>`, is the
/// request's language; without one the request carries none.
#[proc_macro_derive(Request, attributes(backend))]
pub fn derive_request(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    backend::derive_request(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Derive `Response` for a backend response, which names its model.
///
/// The field marked `#[backend(model)]`, a `ModelId`, names the model that
/// produced the response.
#[proc_macro_derive(Response, attributes(backend))]
pub fn derive_response(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    backend::derive_response(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}
