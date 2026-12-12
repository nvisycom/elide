//! `#[derive(AuditHash)]`.

use proc_macro2::{Literal, TokenStream};
use quote::{format_ident, quote};
use syn::{
    Attribute, Data, DeriveInput, Error, Expr, ExprLit, Field, Fields, Lit, Result, Variant,
};

use crate::krate;

pub(crate) fn derive(input: &DeriveInput) -> Result<TokenStream> {
    if let Some(attr) = attrs(&input.attrs).next() {
        return Err(Error::new_spanned(
            attr,
            "`audit_hash` goes on a field (`skip`) or a variant (`tag = N`)",
        ));
    }
    let core = krate::core();
    let ident = &input.ident;
    let body = match &input.data {
        Data::Struct(data) => {
            let writes = written(&data.fields)?.into_iter().map(|(index, field)| {
                let member = krate::member(field, index);
                quote!(hasher.write(&self.#member);)
            });
            quote!(#(#writes)*)
        }
        Data::Enum(data) => {
            let tags = tags(data.variants.iter())?;
            let arms = data
                .variants
                .iter()
                .zip(tags)
                .map(|(variant, tag)| arm(variant, tag))
                .collect::<Result<Vec<_>>>()?;
            // An enum with no variants has no value to match on through a
            // reference, so it matches on the value itself.
            if arms.is_empty() {
                quote!(match *self {})
            } else {
                quote! {
                    match self {
                        #(#arms)*
                    }
                }
            }
        }
        Data::Union(_) => {
            return Err(Error::new_spanned(
                ident,
                "`AuditHash` can only be derived for a struct or an enum",
            ));
        }
    };

    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics #core::audit::AuditHash for #ident #ty_generics #where_clause {
            fn hash_into(&self, hasher: &mut #core::audit::AuditHasher) {
                #body
            }
        }
    })
}

/// The match arm of `variant`: its `tag`, then its fields.
///
/// Each field is bound to a name of the derive's own (`field_0`, ...), so no
/// field can shadow the hasher.
fn arm(variant: &Variant, tag: u8) -> Result<TokenStream> {
    let name = &variant.ident;
    let written = written(&variant.fields)?;
    let binding = |index: usize| format_ident!("field_{index}");
    let writes = written.iter().map(|&(index, _)| {
        let binding = binding(index);
        quote!(hasher.write(#binding);)
    });
    let pattern = match &variant.fields {
        Fields::Named(fields) => {
            let bound = written.iter().map(|&(index, field)| {
                let member = &field.ident;
                let binding = binding(index);
                quote!(#member: #binding)
            });
            let rest = (written.len() < fields.named.len()).then(|| quote!(..));
            quote!(Self::#name { #(#bound,)* #rest })
        }
        Fields::Unnamed(fields) => {
            let slots = (0..fields.unnamed.len()).map(|index| {
                if written.iter().any(|&(written, _)| written == index) {
                    let binding = binding(index);
                    quote!(#binding)
                } else {
                    quote!(_)
                }
            });
            quote!(Self::#name(#(#slots),*))
        }
        Fields::Unit => quote!(Self::#name),
    };
    let tag = Literal::u8_unsuffixed(tag);
    Ok(quote! {
        #pattern => {
            hasher.write::<u8>(&#tag);
            #(#writes)*
        }
    })
}

/// The tag of each of `variants`, in order: a variant's
/// `#[audit_hash(tag = N)]`, else its explicit discriminant, else the tag of
/// the variant before it plus one, from `0`. For an enum with no tag
/// attributes, that is each variant's discriminant.
///
/// A tag is an integer literal in `0..=255`, and no two variants share one, so
/// no two variants write the same bytes.
fn tags<'a>(variants: impl Iterator<Item = &'a Variant>) -> Result<Vec<u8>> {
    let mut tags: Vec<(u8, &Variant)> = Vec::new();
    let mut next: u64 = 0;
    for variant in variants {
        let attribute = attribute_tag(variant)?;
        let discriminant = match &variant.discriminant {
            Some((_, expr)) => Some(literal(expr, "an explicit discriminant")?),
            None => None,
        };
        let value = match (attribute, discriminant) {
            (Some(_), Some(_)) => {
                return Err(Error::new_spanned(
                    variant,
                    "a variant takes its tag from `#[audit_hash(tag = N)]` or its \
                     discriminant, not both",
                ));
            }
            (Some(value), None) | (None, Some(value)) => value,
            (None, None) => next,
        };
        let tag = u8::try_from(value).map_err(|_| {
            Error::new_spanned(variant, format!("tag {value} does not fit in a byte"))
        })?;
        if let Some((_, other)) = tags.iter().find(|(known, _)| *known == tag) {
            return Err(Error::new_spanned(
                variant,
                format!("tag {tag} is already the tag of `{}`", other.ident),
            ));
        }
        tags.push((tag, variant));
        next = value + 1;
    }
    Ok(tags.into_iter().map(|(tag, _)| tag).collect())
}

/// The value of `variant`'s `#[audit_hash(tag = N)]`, if it has one.
fn attribute_tag(variant: &Variant) -> Result<Option<u64>> {
    let mut tag = None;
    for attr in attrs(&variant.attrs) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("tag") {
                return Err(meta.error("expected `tag = N`"));
            }
            if tag.is_some() {
                return Err(meta.error("`tag` is given twice"));
            }
            tag = Some(literal(&meta.value()?.parse()?, "a tag")?);
            Ok(())
        })?;
    }
    Ok(tag)
}

/// The value of `expr`, which must be an integer literal (of any suffix).
fn literal(expr: &Expr, what: &str) -> Result<u64> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Int(int), ..
        }) => int.base10_parse(),
        _ => Err(Error::new_spanned(
            expr,
            format!("{what} must be an integer literal for `AuditHash`"),
        )),
    }
}

/// The `#[audit_hash(...)]` attributes among `attrs`.
fn attrs(attrs: &[Attribute]) -> impl Iterator<Item = &Attribute> {
    attrs.iter().filter(|a| a.path().is_ident("audit_hash"))
}

/// The fields of `fields` a digest writes, with their positions: all but those
/// marked `#[audit_hash(skip)]`.
fn written(fields: &Fields) -> Result<Vec<(usize, &Field)>> {
    let mut written = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let mut skip = false;
        for attr in attrs(&field.attrs) {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("skip") {
                    skip = true;
                    Ok(())
                } else {
                    Err(meta.error("expected `skip`"))
                }
            })?;
        }
        if !skip {
            written.push((index, field));
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    /// The error deriving for `input` gives.
    fn error(input: DeriveInput) -> String {
        derive(&input).unwrap_err().to_string()
    }

    /// The tags deriving for `input`, an enum, resolves.
    fn resolved(input: DeriveInput) -> Vec<u8> {
        let Data::Enum(data) = input.data else {
            unreachable!("an enum")
        };
        tags(data.variants.iter()).unwrap()
    }

    #[test]
    fn an_implicit_tag_follows_the_one_before_it() {
        let input = parse_quote! {
            enum Kind { A, #[audit_hash(tag = 5)] B, C, D = 9u16, E }
        };
        assert_eq!(resolved(input), [0, 5, 6, 9, 10]);
    }

    #[test]
    fn two_variants_with_one_tag_are_refused() {
        let input = parse_quote! {
            enum Kind { #[audit_hash(tag = 1)] A, #[audit_hash(tag = 0)] B, C }
        };
        assert_eq!(error(input), "tag 1 is already the tag of `A`");
        let input = parse_quote! {
            enum Kind { A = 1, #[audit_hash(tag = 1)] B }
        };
        assert_eq!(error(input), "tag 1 is already the tag of `A`");
    }

    #[test]
    fn a_tag_past_a_byte_is_refused() {
        let input = parse_quote! {
            enum Kind { A = 256u16 }
        };
        assert_eq!(error(input), "tag 256 does not fit in a byte");
        let input = parse_quote! {
            enum Kind { A = 255, B }
        };
        assert_eq!(error(input), "tag 256 does not fit in a byte");
    }

    #[test]
    fn a_tag_that_is_no_literal_is_refused() {
        let input = parse_quote! {
            enum Kind { #[audit_hash(tag = TAG)] A }
        };
        assert_eq!(
            error(input),
            "a tag must be an integer literal for `AuditHash`"
        );
    }

    #[test]
    fn a_tag_and_a_discriminant_together_are_refused() {
        let input = parse_quote! {
            enum Kind { #[audit_hash(tag = 1)] A = 1 }
        };
        assert!(error(input).contains("not both"));
    }

    #[test]
    fn a_field_named_hasher_is_bound_apart_from_the_hasher() {
        let input = parse_quote! {
            enum Kind { A { hasher: u8, #[audit_hash(skip)] skipped: u8 } }
        };
        let expanded = derive(&input).unwrap().to_string();
        assert!(expanded.contains("hasher : field_0"), "{expanded}");
        assert!(expanded.contains("hasher . write (field_0)"), "{expanded}");
    }

    #[test]
    fn a_container_attribute_is_refused() {
        let input = parse_quote! {
            #[audit_hash(skip)]
            struct Plain { a: u8 }
        };
        assert!(error(input).contains("goes on a field"));
    }
}
