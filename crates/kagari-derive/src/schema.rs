//! Static Serde shape discovery honors only the reviewed finite attribute subset.
mod attributes;
use crate::support::{Support, resolve_type_name};
use attributes::{Attributes, Location, short_name};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Error, Fields, Result, ext::IdentExt};

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    let support = Support::resolve()?;
    let runtime = support.compact;
    let script_ty = support.ty;
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &input.generics,
            "KagariSchema requires a finite nongeneric owned Rust type",
        ));
    }
    let attributes = Attributes::parse(&input.attrs, Location::Container)?;
    let ident = &input.ident;
    let (name, path) = resolve_type_name(
        ident,
        attributes.kagari_name.or(attributes.rename),
        attributes.kagari_path,
    )?;
    short_name(&name, ident)?;
    let (kind, body) = match &input.data {
        Data::Struct(data) => {
            let Fields::Named(fields) = &data.fields else {
                return Err(Error::new_spanned(
                    ident,
                    "KagariSchema structs require named fields",
                ));
            };
            let mut schemas = vec![];
            for field in &fields.named {
                let options = Attributes::parse(&field.attrs, Location::Field)?;
                if options.skip {
                    continue;
                }
                let member = field.ident.as_ref().expect("named field");
                let name = options.name(
                    &member.unraw().to_string(),
                    attributes.rename_all.as_deref(),
                    false,
                )?;
                short_name(&name, member)?;
                let ty = &field.ty;
                schemas.push(quote! { (#name, registration.serde_field::<#ty>()?) });
            }
            (
                quote! { Struct },
                quote! { Struct(::std::vec![#(#schemas),*]) },
            )
        }
        Data::Enum(data) => {
            let mut schemas = vec![];
            for variant in &data.variants {
                let options = Attributes::parse(&variant.attrs, Location::Variant)?;
                if options.skip {
                    continue;
                }
                let name = options.name(
                    &variant.ident.unraw().to_string(),
                    attributes.rename_all.as_deref(),
                    true,
                )?;
                short_name(&name, &variant.ident)?;
                let fields = match &variant.fields {
                    Fields::Unit => vec![],
                    Fields::Unnamed(fields) if fields.unnamed.len() <= 12 => {
                        fields.unnamed.iter().collect()
                    }
                    _ => {
                        return Err(Error::new_spanned(
                            &variant.ident,
                            "KagariSchema variants require unit or tuple payloads of at most twelve fields",
                        ));
                    }
                };
                let mut types = vec![];
                for field in fields {
                    let options = Attributes::parse(&field.attrs, Location::TupleField)?;
                    if !options.skip {
                        types.push(&field.ty);
                    }
                }
                schemas.push(
                    quote! { (#name, ::std::vec![#(registration.serde_field::<#types>()?),*]) },
                );
            }
            if schemas.is_empty() {
                return Err(Error::new_spanned(
                    ident,
                    "KagariSchema requires at least one non-skipped variant",
                ));
            }
            (quote! { Enum }, quote! { Enum(::std::vec![#(#schemas),*]) })
        }
        Data::Union(_) => {
            return Err(Error::new_spanned(
                ident,
                "KagariSchema does not support unions",
            ));
        }
    };
    Ok(quote! {
        impl #runtime::RecordCarrier for #ident {
            type Route = Self;
        }

        impl #runtime::RecordDefinition for #ident {
            type Codec = #runtime::SerdeRecord<(), Self>;

            #path
            const NAME: &'static str = #name;
            const KIND: #runtime::RecordKind = #runtime::RecordKind::#kind;

            fn record_shape(registration: &mut #runtime::RecordRegistration<'_>) -> ::core::result::Result<#runtime::RecordShape, #runtime::InstallError> {
                let _ = &registration;
                ::core::result::Result::Ok(#runtime::RecordShape::#body)
            }
        }

        impl #runtime::RecordFieldType for #ident {
            fn record_field_type(registration: &mut #runtime::RecordRegistration<'_>) -> ::core::result::Result<#script_ty, #runtime::InstallError> {
                registration.dependency::<Self>()
            }
        }

        impl #runtime::SerdeFieldType for #ident {}
    })
}
