//! Select the narrow SDK macro surface or the lower-layer Runtime consumer.
use std::env;

use proc_macro_crate::{Error as LookupError, FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{Error, Ident, LitStr, Result, ext::IdentExt, parse_str};

/// A full path selects the script declaration. Reject conflicting spelling
/// eagerly so a rename cannot silently change the registration target.
pub(super) fn dto_name(
    ident: &Ident,
    name: Option<String>,
    path: Option<LitStr>,
) -> Result<(String, TokenStream)> {
    let Some(path) = path else {
        return Ok((name.unwrap_or_else(|| ident.unraw().to_string()), quote!()));
    };
    let qualified = path.value();
    let Some((_, last)) = qualified.rsplit_once("::") else {
        return Err(Error::new_spanned(
            path,
            "expected package::module::Type or package::Type",
        ));
    };
    if qualified
        .split("::")
        .any(|part| part.is_empty() || part.trim() != part)
    {
        return Err(Error::new_spanned(path, "expected a canonical DTO path"));
    }
    if name.is_some_and(|name| name != last) {
        return Err(Error::new_spanned(
            path,
            "DTO path conflicts with the renamed type",
        ));
    }
    Ok((
        last.to_owned(),
        quote! {
            const PATH: ::core::option::Option<&'static str> = ::core::option::Option::Some(#path);
        },
    ))
}

pub(super) struct Support {
    pub compact: TokenStream,
    pub host_field: TokenStream,
    pub ty: TokenStream,
}

impl Support {
    pub fn resolve() -> Result<Self> {
        // SDK examples and tests also exercise Runtime directly, without
        // enabling the public derive feature on the library under test.
        if env::var("CARGO_PKG_NAME").as_deref() != Ok("kagari") {
            match crate_name("kagari") {
                Ok(FoundCrate::Name(name)) => {
                    let name = parse_str::<Ident>(&name)?;
                    return Ok(Self {
                        compact: quote!(::#name::__private),
                        host_field: quote!(::#name::__private::HostField),
                        ty: quote!(::#name::__private::Ty),
                    });
                }
                Ok(FoundCrate::Itself) | Err(LookupError::CrateNotFound { .. }) => {}
                Err(error) => return Err(Error::new(Span::call_site(), error)),
            }
        }
        Ok(Self {
            compact: quote!(::kagari_runtime::compact),
            host_field: quote!(::kagari_runtime::host::HostField),
            ty: quote!(::kagari_types::ty::Ty),
        })
    }
}
