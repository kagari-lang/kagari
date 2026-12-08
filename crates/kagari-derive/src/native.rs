use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Error, Index, Member, Path, Result};

pub(super) fn expand_data(input: &DeriveInput) -> Result<TokenStream> {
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
                fn require_edge_free<T: ::kagari_runtime::native::payload::data::NativeData>(_: &T) {}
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
        unsafe impl ::kagari_runtime::native::payload::data::NativeData for #ident {}
    })
}

pub(super) fn expand_type(input: &DeriveInput) -> Result<TokenStream> {
    check_nongeneric(input, "KagariType")?;
    let ident = &input.ident;
    let mut target = None;
    for attribute in input
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("kagari"))
    {
        attribute.parse_nested_meta(|meta| {
            if !meta.path.is_ident("target") {
                return Err(meta.error("expected `target = path::TO_NATIVE_TARGET`"));
            }
            if target.is_some() {
                return Err(meta.error("duplicate KagariType target"));
            }
            target = Some(meta.value()?.parse::<Path>()?);
            Ok(())
        })?;
    }
    let target = target.ok_or_else(|| {
        Error::new_spanned(
            ident,
            "KagariType requires #[kagari(target = path::TO_NATIVE_TARGET)]",
        )
    })?;
    Ok(quote! {
        impl ::kagari_runtime::native::managed::ManagedType for #ident {
            const TARGET: ::kagari_runtime::native::managed::NativeTarget = #target;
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
