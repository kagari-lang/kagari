use crate::support::{Support, TypeName, check_name, split_path};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Error, Index, LitByteStr, Member, Path, Result, ext::IdentExt};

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

pub(super) fn expand_native(input: &DeriveInput) -> Result<TokenStream> {
    let data = expand_data(input)?;
    let identity = identity(input, TargetMode::Provider)?;
    Ok(quote! {
        #data
        #identity
    })
}

pub(super) fn expand_type(input: &DeriveInput) -> Result<TokenStream> {
    check_nongeneric(input, "KagariType")?;
    identity(input, TargetMode::Exact)
}

enum TargetMode {
    Provider,
    Exact,
}

fn identity(input: &DeriveInput, mode: TargetMode) -> Result<TokenStream> {
    let runtime = Support::resolve()?.compact;
    let ident = &input.ident;
    let mut options = TypeName::default();
    let mut descriptor = None;
    for attribute in input.attrs.iter().filter(|a| a.path().is_ident("kagari")) {
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("target") {
                if descriptor.is_some() {
                    return Err(meta.error("duplicate Native target descriptor"));
                }
                descriptor = Some(meta.value()?.parse::<Path>()?);
                Ok(())
            } else {
                options.parse(meta)
            }
        })?;
    }
    let TypeName { name, path } = options;
    let mut consistency = TokenStream::new();
    let target = match (path, descriptor) {
        (Some(path), Some(_)) => {
            return Err(Error::new_spanned(
                path,
                "select one Native path or target descriptor",
            ));
        }
        (Some(path), None) => {
            let qualified = path.value();
            let (owner, last) = split_path(&path, &qualified, name.as_deref())?;
            let mut modules = owner.split("::");
            let package = modules.next().expect("canonical owner");
            quote!(#runtime::NativeTarget::new(#package, &[#(#modules),*], #last))
        }
        (None, Some(descriptor)) => {
            if let Some(name) = name {
                check_name(ident, &name)?;
                // A descriptor can come from another crate. Validate its name
                // in the consumer's const evaluator, without invoking user code.
                let expected = LitByteStr::new(name.as_bytes(), ident.span());
                consistency = quote! {
                    const _: () = ::core::assert!(
                        ::core::matches!(
                            <#ident as #runtime::ManagedType>::TARGET.name().as_bytes(),
                            #expected
                        ),
                        "Native target conflicts with the renamed type"
                    );
                };
            }
            quote!(#descriptor)
        }
        (None, None) => {
            if matches!(mode, TargetMode::Exact) {
                return Err(Error::new_spanned(
                    ident,
                    "KagariType requires an explicit Native path or target descriptor",
                ));
            }
            let name = name.unwrap_or_else(|| ident.unraw().to_string());
            check_name(ident, &name)?;
            return Ok(quote! {
                impl #runtime::NativeIdentity for #ident {
                    type Origin = #runtime::ModuleRelative;
                    const NAME: &'static str = #name;
                }
            });
        }
    };
    Ok(quote! {
        impl #runtime::ManagedType for #ident {
            const TARGET: #runtime::NativeTarget = #target;
        }
        #consistency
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
