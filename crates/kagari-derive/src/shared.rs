//! Prove immutable snapshot storage and issue direct field selectors.

use crate::support::{Support, parse_type_name, split_path};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Attribute, Data, DeriveInput, Error, Fields, LitStr, Result, ext::IdentExt};

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream> {
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &input.generics,
            "SharedType requires a nongeneric Rust struct",
        ));
    }
    let ident = &input.ident;
    let Data::Struct(data) = &input.data else {
        return Err(Error::new_spanned(
            ident,
            "SharedType requires a struct with named fields",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(Error::new_spanned(
            ident,
            "SharedType requires a struct with named fields",
        ));
    };
    let runtime = Support::resolve()?.compact;
    let (name, path) = parse_type_name(input)?;
    let mut members = Vec::new();
    let mut selectors = Vec::new();
    let mut projections = Vec::new();
    for field in &fields.named {
        let member = field.ident.as_ref().expect("named field");
        members.push(member);
        if skip_projection(&field.attrs)? {
            continue;
        }
        let method = format_ident!("shared_{}", member.unraw());
        let label = member.unraw().to_string();
        projections.push(quote! { fields.add(#label, Self::#method()); });
        let vis = &field.vis;
        let ty = &field.ty;
        // Infer the target from the actual field before comparing it with the
        // public signature. Re-expanding a type macro must never let a coercion
        // through user-defined Deref become part of the trusted selector.
        selectors.push(quote! {
            #vis fn #method() -> #runtime::SharedField<Self, #ty> {
                let select: for<'a> fn(&'a Self) -> &'a _ = |owner| &owner.#member;
                unsafe { #runtime::SharedField::new(select) }
            }
        });
    }

    // Check the complete struct independently of the generated signatures.
    // A user-defined destructor would overlap the blanket implementation.
    let no_drop = format_ident!("__KagariNoDropFor{}", ident.unraw());
    Ok(quote! {
        const _: () = {
            trait #no_drop {}

            #[allow(drop_bounds)]
            impl<T: ::core::ops::Drop> #no_drop for T {}

            impl #no_drop for #ident {}

            fn require_snapshot<T: #runtime::Snapshot>(_: &T) {}

            fn check(owner: &#ident) {
                let #ident { #(#members: _,)* } = owner;
                #(require_snapshot(&owner.#members);)*
            }

            let _ = check;
        };

        unsafe impl #runtime::Snapshot for #ident {}

        impl #runtime::SharedType for #ident {
            const NAME: &'static str = #name;
            #path

            fn fields(fields: &mut #runtime::SnapshotFields<Self>) {
                #(#projections)*
            }
        }

        impl #ident {
            #(#selectors)*
        }
    })
}

fn skip_projection(attributes: &[Attribute]) -> Result<bool> {
    let mut skip = false;
    let mut adapter = false;
    for attribute in attributes.iter().filter(|a| a.path().is_ident("kagari")) {
        attribute.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") && !skip {
                skip = true;
            } else if meta.path.is_ident("as") && !adapter {
                // A dual KagariValue derive may select a script collection.
                // The snapshot always projects the original Rust storage.
                let target = meta.value()?.parse::<LitStr>()?;
                split_path(&target, &target.value(), None)?;
                adapter = true;
            } else {
                return Err(meta.error("expected a unique `skip` or KagariValue `as` adapter"));
            }
            Ok(())
        })?;
    }
    Ok(skip)
}
