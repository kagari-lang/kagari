//! Generated converters reuse the runtime's checked scoped struct/variant helpers.
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
    Attribute, Data, DeriveInput, Error, Fields, Ident, LitStr, Result, ext::IdentExt, parse_str,
    token,
};

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &input.generics,
            "KagariValue requires a finite nongeneric Rust type; use an explicit adapter for generic factories or borrowed data",
        ));
    }
    let name = input.ident.unraw().to_string();
    let mut script_name = name;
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
                if !meta.path.is_ident("name") { return Err(meta.error("unsupported KagariValue attribute; only a short name override is supported")); }
                script_name = meta.value()?.parse::<LitStr>()?.value();
                Ok(())
            })?;
        } else if attribute.path().is_ident("serde") {
            return Err(Error::new_spanned(
                attribute,
                "KagariValue uses the direct Rust representation; serialization attributes require KagariSchema and the explicit Serde adapter",
            ));
        }
    }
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
                decoders.push(quote! { #member: fields.field::<#ty>(#name)? });
            }
            (
                quote! { Struct },
                quote! { Struct(vec![#(#schemas),*]) },
                quote! {},
                quote! { #(#encoders)* Ok(()) },
                quote! { Ok(Self { #(#decoders),* }) },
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
                schemas.push(quote! { (#name, vec![#(registration.field::<#types>()?),*]) });
                if matches!(variant.fields, Fields::Unit) {
                    names.push(quote! { Self::#member => #name });
                    encoders.push(quote! { Self::#member => Ok(()) });
                    decoders.push(quote! { Some(#name) => Ok(Self::#member) });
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
                        .push(quote! { Self::#member(#(#variables),*) => { #(#writers)* Ok(()) } });
                    decoders.push(quote! { Some(#name) => Ok(Self::#member(#(fields.element::<#types>(#indices)?),*)) });
                }
            }
            (
                quote! { Enum },
                quote! { Enum(vec![#(#schemas),*]) },
                quote! { fn variant(&self) -> Option<&'static str> { Some(match self { #(#names),* }) } },
                quote! { match self { #(#encoders),* } },
                quote! { match fields.variant() {
                    #(#decoders,)*
                    _ => Err(::kagari_runtime::compact::NativeFault::Failed("enum variant differs from the Rust DTO schema")),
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
        impl ::kagari_runtime::compact::DtoDefinition for #ident {
            const NAME: &'static str = #script_name;
            const KIND: ::kagari_runtime::compact::DtoKind = ::kagari_runtime::compact::DtoKind::#kind;

            fn dto_shape(registration: &mut ::kagari_runtime::compact::DtoRegistration<'_>) -> Result<::kagari_runtime::compact::DtoShape, ::kagari_runtime::compact::InstallError> {
                let _ = &registration;
                Ok(::kagari_runtime::compact::DtoShape::#shape)
            }
        }

        impl ::kagari_runtime::compact::DtoRecord for #ident {
            #select_variant

            fn write(self, fields: &mut ::kagari_runtime::compact::DtoWriter<'_, '_, '_>) -> Result<(), ::kagari_runtime::compact::NativeFault> {
                let _ = &fields;
                #encode
            }

            fn read(fields: &mut ::kagari_runtime::compact::DtoReader<'_, '_, '_>) -> Result<Self, ::kagari_runtime::compact::NativeFault> {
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
