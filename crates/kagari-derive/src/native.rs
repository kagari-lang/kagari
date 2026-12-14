use crate::support::Support;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Error, Index, LitStr, Member, Path, Result};

pub(super) fn expand_data(input: &DeriveInput) -> Result<TokenStream> {
    let runtime = Support::resolve()?.compact;
    check_nongeneric(input, "NativeData")?;
    let ident = &input.ident;
    let Data::Struct(data) = &input.data else {
        return Err(Error::new_spanned(
            ident,
            "NativeData requires a Rust struct",
        ));
    };

    let members = data.fields.iter().enumerate().map(|(index, field)| {
        field
            .ident
            .clone()
            .map_or_else(|| Member::Unnamed(Index::from(index)), Member::Named)
    });
    let proof = if data.fields.is_empty() {
        TokenStream::new()
    } else {
        quote! {
            const _: () = {
                fn require_edge_free<T: #runtime::NativeData>(_: &T) {}
                fn check(value: &#ident) {
                    #(require_edge_free(&value.#members);)*
                }
                let _ = check;
            };
        }
    };

    // Prove the actual field types, without re-expanding type syntax from the input.
    // The trait's Copy supertrait also rules out a user-defined destructor.
    Ok(quote! {
        #proof
        unsafe impl #runtime::NativeData for #ident {}
    })
}

pub(super) fn expand_type(input: &DeriveInput) -> Result<TokenStream> {
    let runtime = Support::resolve()?.compact;
    check_nongeneric(input, "KagariType")?;
    let ident = &input.ident;
    let mut target = None;
    for attribute in input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("kagari"))
    {
        attribute.parse_nested_meta(|meta| {
            if target.is_some() {
                return Err(meta.error("duplicate KagariType target"));
            }
            target = Some(if meta.path.is_ident("path") {
                let path = meta.value()?.parse::<LitStr>()?;
                let value = path.value();
                let parts: Vec<_> = value.split("::").collect();
                let [package, modules @ .., name] = parts.as_slice() else {
                    return Err(meta.error("expected package::module::Type or package::Type"));
                };
                if parts
                    .iter()
                    .any(|part| part.is_empty() || part.trim() != *part)
                {
                    return Err(meta.error("expected a canonical Native path"));
                }
                quote!(#runtime::NativeTarget::new(#package, &[#(#modules),*], #name))
            } else if meta.path.is_ident("target") {
                let path = meta.value()?.parse::<Path>()?;
                quote!(#path)
            } else {
                return Err(meta.error("expected a Native path or target descriptor"));
            });
            Ok(())
        })?;
    }
    let target = target.ok_or_else(|| {
        Error::new_spanned(
            ident,
            "KagariType requires a #[kagari(path = \"package::Type\")] or target descriptor",
        )
    })?;
    Ok(quote! {
        impl #runtime::ManagedType for #ident {
            const TARGET: #runtime::NativeTarget = #target;
        }
    })
}

fn check_nongeneric(input: &DeriveInput, derive: &str) -> Result<()> {
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &input.generics,
            format!("{derive} requires a nongeneric Rust type"),
        ));
    }
    Ok(())
}
