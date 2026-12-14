//! Generated converters reuse the runtime's checked scoped struct/variant helpers.
use crate::support::{Support, dto_name};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
    Attribute, Data, DeriveInput, Error, Fields, Ident, LitStr, Result, ext::IdentExt, parse_str,
    token,
};

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    let support = Support::resolve()?;
    let runtime = support.compact;
    let script_ty = support.ty;
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &input.generics,
            "KagariValue requires a finite nongeneric Rust type; use an explicit adapter for generic factories or borrowed data",
        ));
    }
    let mut name = None;
    let mut path = None;
    for attribute in &input.attrs {
        if attribute.path().is_ident("repr") {
            attribute.parse_nested_meta(|meta| {
                if meta.path.is_ident("packed") {
                    return Err(meta.error("KagariValue does not support packed representations"));
                }
                if !meta.input.is_empty() && meta.input.peek(token::Paren) {
                    let content;
                    syn::parenthesized!(content in meta.input);
                    let _: TokenStream = content.parse()?;
                }
                Ok(())
            })?;
        } else if attribute.path().is_ident("kagari") {
            attribute.parse_nested_meta(|meta| {
                if meta.path.is_ident("name") && name.is_none() {
                    name = Some(meta.value()?.parse::<LitStr>()?.value());
                } else if meta.path.is_ident("path") && path.is_none() {
                    path = Some(meta.value()?.parse::<LitStr>()?);
                } else {
                    return Err(meta.error("expected a unique DTO name or path"));
                }
                Ok(())
            })?;
        } else if attribute.path().is_ident("serde") {
            return Err(Error::new_spanned(
                attribute,
                "KagariValue uses the direct Rust representation; serialization attributes require KagariSchema and the explicit Serde adapter",
            ));
        }
    }
    let (script_name, path) = dto_name(&input.ident, name, path)?;
    if script_name.contains('#') || parse_str::<Ident>(&script_name).is_err() {
        return Err(Error::new_spanned(
            &input.ident,
            "KagariValue name must be a short script identifier; the registering module owns its namespace",
        ));
    }
    let ident = &input.ident;
    let (kind, shape, select_variant, encode, decode) = match &input.data {
        Data::Struct(data) => {
            let Fields::Named(fields) = &data.fields else {
                return Err(Error::new_spanned(
                    ident,
                    "KagariValue structs require named fields",
                ));
            };
            let mut schemas = Vec::new();
            let mut encoders = Vec::new();
            let mut decoders = Vec::new();
            for field in &fields.named {
                reject_attributes(&field.attrs)?;
                let member = field.ident.as_ref().expect("named field");
                let name = member.unraw().to_string();
                let ty = &field.ty;
                schemas.push(quote! { (#name, registration.field::<#ty>()?) });
                encoders.push(quote! { fields.field(#name, self.#member)?; });
                decoders.push(quote! { #member: fields.field::<#ty, _>(#name)? });
            }
            (
                quote! { Struct },
                quote! { Struct(::std::vec![#(#schemas),*]) },
                quote! {},
                quote! { #(#encoders)* ::core::result::Result::Ok(()) },
                quote! { ::core::result::Result::Ok(Self { #(#decoders),* }) },
            )
        }
        Data::Enum(data) => {
            if data.variants.is_empty() {
                return Err(Error::new_spanned(
                    ident,
                    "KagariValue requires at least one enum variant",
                ));
            }
            let mut schemas = Vec::new();
            let mut names = Vec::new();
            let mut encoders = Vec::new();
            let mut decoders = Vec::new();
            for variant in &data.variants {
                reject_attributes(&variant.attrs)?;
                let member = &variant.ident;
                let name = member.unraw().to_string();
                let fields = match &variant.fields {
                    Fields::Unit => Vec::new(),
                    Fields::Unnamed(fields) if fields.unnamed.len() <= 12 => {
                        fields.unnamed.iter().collect()
                    }
                    _ => {
                        return Err(Error::new_spanned(
                            member,
                            "KagariValue enum variants require unit or tuple payloads of at most twelve fields",
                        ));
                    }
                };
                for field in &fields {
                    reject_attributes(&field.attrs)?;
                }
                let types: Vec<_> = fields.iter().map(|field| &field.ty).collect();
                schemas.push(quote! { (#name, ::std::vec![#(registration.field::<#types>()?),*]) });
                if matches!(variant.fields, Fields::Unit) {
                    names.push(quote! { Self::#member => #name });
                    encoders.push(quote! { Self::#member => ::core::result::Result::Ok(()) });
                    decoders.push(quote! { ::core::option::Option::Some(#name) => ::core::result::Result::Ok(Self::#member) });
                } else {
                    let indices = 0..fields.len();
                    let variables = indices
                        .clone()
                        .map(|index| format_ident!("field_{index}"))
                        .collect::<Vec<_>>();
                    let writers = indices
                        .clone()
                        .zip(&variables)
                        .map(|(index, field)| quote! { fields.element(#index, #field)?; });
                    names.push(quote! { Self::#member(..) => #name });
                    encoders
                        .push(quote! { Self::#member(#(#variables),*) => { #(#writers)* ::core::result::Result::Ok(()) } });
                    decoders.push(quote! { ::core::option::Option::Some(#name) => ::core::result::Result::Ok(Self::#member(#(fields.element::<#types, _>(#indices)?),*)) });
                }
            }
            (
                quote! { Enum },
                quote! { Enum(::std::vec![#(#schemas),*]) },
                quote! { fn variant(&self) -> ::core::option::Option<&'static str> { ::core::option::Option::Some(match self { #(#names),* }) } },
                quote! { match self { #(#encoders),* } },
                quote! { match fields.variant() {
                    #(#decoders,)*
                    _ => ::core::result::Result::Err(#runtime::NativeFault::Failed("enum variant differs from the Rust DTO schema")),
                } },
            )
        }
        Data::Union(_) => {
            return Err(Error::new_spanned(
                ident,
                "KagariValue does not support unions",
            ));
        }
    };
    Ok(quote! {
        impl #runtime::DtoDefinition for #ident {
            type Codec = Self;

            #path
            const NAME: &'static str = #script_name;
            const KIND: #runtime::DtoKind = #runtime::DtoKind::#kind;

            fn dto_shape(registration: &mut #runtime::DtoRegistration<'_>) -> ::core::result::Result<#runtime::DtoShape, #runtime::InstallError> {
                let _ = &registration;
                ::core::result::Result::Ok(#runtime::DtoShape::#shape)
            }
        }

        impl #runtime::DtoFieldType for #ident {
            fn dto_field_type(registration: &mut #runtime::DtoRegistration<'_>) -> ::core::result::Result<#script_ty, #runtime::InstallError> {
                registration.dependency::<Self>()
            }
        }

        impl #runtime::DtoRecord for #ident {
            #select_variant

            fn write(self, fields: &mut #runtime::DtoWriter<'_, '_, '_>) -> ::core::result::Result<(), #runtime::NativeFault> {
                let _ = &fields;
                #encode
            }

            fn read(fields: &mut #runtime::DtoReader<'_, '_, '_>) -> ::core::result::Result<Self, #runtime::NativeFault> {
                let _ = &fields;
                #decode
            }
        }
    })
}

fn reject_attributes(attributes: &[Attribute]) -> Result<()> {
    for attribute in attributes {
        if attribute.path().is_ident("kagari") || attribute.path().is_ident("serde") {
            return Err(Error::new_spanned(
                attribute,
                "KagariValue exports the direct Rust field shape; use KagariSchema with Serde for serialization attributes or an explicit converter",
            ));
        }
    }
    Ok(())
}
