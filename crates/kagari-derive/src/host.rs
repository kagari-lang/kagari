use crate::support::Support;
use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::{Data, DeriveInput, Error, Fields, Ident, Result, ext::IdentExt, spanned::Spanned};

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    let support = Support::resolve()?;
    let runtime = support.compact;
    let host_field = support.host_field;
    let ident = &input.ident;
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &input.generics,
            "HostType requires a nongeneric Rust struct",
        ));
    }
    let Data::Struct(data) = &input.data else {
        return Err(Error::new_spanned(
            ident,
            "HostType requires a struct with named fields",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(Error::new_spanned(
            ident,
            "HostType requires a struct with named fields",
        ));
    };
    if let Some(attribute) = input
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("kagari"))
    {
        return Err(Error::new_spanned(
            attribute,
            "HostType attributes apply to fields only",
        ));
    }

    let mut descriptors = Vec::new();
    for field in &fields.named {
        let mut mode = None;
        for attribute in field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("kagari"))
        {
            let option = attribute.parse_args::<Ident>()?;
            let next = match option.to_string().as_str() {
                "readonly" => FieldMode::Readonly,
                "skip" => FieldMode::Skip,
                _ => return Err(Error::new_spanned(option, "expected `readonly` or `skip`")),
            };
            if mode.replace(next).is_some() {
                return Err(Error::new_spanned(
                    option,
                    "a HostType field accepts only one of `readonly` or `skip`",
                ));
            }
        }
        if matches!(mode, Some(FieldMode::Skip)) {
            continue;
        }
        let member = field.ident.as_ref().expect("named field");
        let name = member.unraw().to_string();
        let ty = &field.ty;
        let setter = if matches!(mode, Some(FieldMode::Readonly)) {
            quote! { ::core::option::Option::None }
        } else {
            quote! {
                ::core::option::Option::Some(|value: &mut Self, next: #ty| value.#member = next)
            }
        };
        descriptors.push(quote_spanned! {ty.span()=>
            #host_field::new::<#ty>(
                #name,
                |value: &Self| &value.#member,
                #setter,
            )
        });
    }
    Ok(quote! {
        impl #runtime::HostType for #ident {
            fn host_fields() -> ::std::vec::Vec<#host_field<Self>> {
                ::std::vec![#(#descriptors),*]
            }
        }
    })
}

// The absence of an attribute is the writable case.
enum FieldMode {
    Readonly,
    Skip,
}
