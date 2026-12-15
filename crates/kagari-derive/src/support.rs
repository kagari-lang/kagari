//! Select the narrow SDK macro surface or the lower-layer Runtime consumer.
use std::env;

use proc_macro_crate::{Error as LookupError, FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{
    DeriveInput, Error, Ident, LitStr, Result, ext::IdentExt, meta::ParseNestedMeta, parse_str,
};

#[derive(Default)]
pub(super) struct TypeName {
    pub(super) name: Option<String>,
    pub(super) path: Option<LitStr>,
}

impl TypeName {
    pub(super) fn parse(&mut self, meta: ParseNestedMeta<'_>) -> Result<()> {
        if meta.path.is_ident("name") && self.name.is_none() {
            self.name = Some(meta.value()?.parse::<LitStr>()?.value());
        } else if meta.path.is_ident("path") && self.path.is_none() {
            self.path = Some(meta.value()?.parse::<LitStr>()?);
        } else {
            return Err(meta.error("expected a unique type name or path"));
        }
        Ok(())
    }
}

/// Parse the common container attributes for direct Value and Host declarations.
pub(super) fn parse_type_name(input: &DeriveInput) -> Result<(String, TokenStream)> {
    let mut options = TypeName::default();
    for attribute in input.attrs.iter().filter(|a| a.path().is_ident("kagari")) {
        attribute.parse_nested_meta(|meta| options.parse(meta))?;
    }
    let (name, path) = resolve_type_name(&input.ident, options.name, options.path)?;
    check_name(&input.ident, &name)?;
    Ok((name, path))
}

pub(super) fn check_name(ident: &Ident, name: &str) -> Result<()> {
    if name.contains('#') || parse_str::<Ident>(name).is_err() {
        return Err(Error::new_spanned(
            ident,
            "expected a short script identifier for the registered type",
        ));
    }
    Ok(())
}

pub(super) fn resolve_type_name(
    ident: &Ident,
    name: Option<String>,
    path: Option<LitStr>,
) -> Result<(String, TokenStream)> {
    let Some(path) = path else {
        return Ok((name.unwrap_or_else(|| ident.unraw().to_string()), quote!()));
    };
    let qualified = path.value();
    let (_, last) = split_path(&path, &qualified, name.as_deref())?;
    Ok((
        last.to_owned(),
        quote! {
            const PATH: ::core::option::Option<&'static str> = ::core::option::Option::Some(#path);
        },
    ))
}

/// Resolve the exact module and declaration. Reject conflicting spelling
/// eagerly so a rename cannot silently change the registration target.
pub(super) fn split_path<'a>(
    path: &LitStr,
    qualified: &'a str,
    name: Option<&str>,
) -> Result<(&'a str, &'a str)> {
    let Some((owner, last)) = qualified.rsplit_once("::") else {
        return Err(Error::new_spanned(
            path,
            "expected package::module::Type or package::Type",
        ));
    };
    if qualified
        .split("::")
        .any(|part| part.is_empty() || part.trim() != part)
    {
        return Err(Error::new_spanned(path, "expected a canonical type path"));
    }
    if name.is_some_and(|name| name != last) {
        return Err(Error::new_spanned(
            path,
            "declaration path conflicts with the renamed type",
        ));
    }
    Ok((owner, last))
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
