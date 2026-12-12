//! `#[derive(AuditHash)]`.

use proc_macro2::{Literal, TokenStream};
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Error, Expr, Field, Fields, Result, Variant};

use crate::krate;

pub(crate) fn derive(input: &DeriveInput) -> Result<TokenStream> {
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
            let arms = data
                .variants
                .iter()
                .enumerate()
                .map(|(index, variant)| arm(variant, index))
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

/// The match arm of `variant`, the `index`th: its tag, then its fields.
fn arm(variant: &Variant, index: usize) -> Result<TokenStream> {
    let name = &variant.ident;
    let tag = tag(variant, index)?;
    let written = written(&variant.fields)?;
    let bind = |index: usize, field: &Field| match &field.ident {
        Some(ident) => ident.clone(),
        None => format_ident!("field_{index}"),
    };
    let writes = written.iter().map(|&(index, field)| {
        let binding = bind(index, field);
        quote!(hasher.write(#binding);)
    });
    let pattern = match &variant.fields {
        Fields::Named(fields) => {
            let names = written.iter().map(|&(index, field)| bind(index, field));
            let rest = (written.len() < fields.named.len()).then(|| quote!(..));
            quote!(Self::#name { #(#names,)* #rest })
        }
        Fields::Unnamed(fields) => {
            let slots = fields.unnamed.iter().enumerate().map(|(index, field)| {
                if written.iter().any(|&(written, _)| written == index) {
                    let binding = bind(index, field);
                    quote!(#binding)
                } else {
                    quote!(_)
                }
            });
            quote!(Self::#name(#(#slots),*))
        }
        Fields::Unit => quote!(Self::#name),
    };
    Ok(quote! {
        #pattern => {
            hasher.write::<u8>(&(#tag));
            #(#writes)*
        }
    })
}

/// The tag of `variant`, the `index`th: its `#[audit_hash(tag = ...)]`, else
/// its explicit discriminant, else its position.
fn tag(variant: &Variant, index: usize) -> Result<TokenStream> {
    let mut tag: Option<Expr> = None;
    for attr in variant
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("audit_hash"))
    {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("tag") {
                return Err(meta.error("expected `tag = ...`"));
            }
            if tag.is_some() {
                return Err(meta.error("`tag` is given twice"));
            }
            tag = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    if let Some(tag) = tag {
        return Ok(quote!(#tag));
    }
    if let Some((_, discriminant)) = &variant.discriminant {
        return Ok(quote!(#discriminant));
    }
    let index = u8::try_from(index)
        .map_err(|_| Error::new_spanned(variant, "an enum digests at most 256 variants"))?;
    let index = Literal::u8_unsuffixed(index);
    Ok(quote!(#index))
}

/// The fields of `fields` a digest writes, with their positions: all but those
/// marked `#[audit_hash(skip)]`.
fn written(fields: &Fields) -> Result<Vec<(usize, &Field)>> {
    let mut written = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let mut skip = false;
        for attr in field
            .attrs
            .iter()
            .filter(|a| a.path().is_ident("audit_hash"))
        {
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
