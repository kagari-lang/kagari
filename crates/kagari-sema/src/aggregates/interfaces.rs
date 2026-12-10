//! Bounded structural validation of interface ancestry in value types.

use crate::aggregates::CatalogView;
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
};

impl CatalogView<'_> {
    /// Canonicalizes value arguments within a requirement or implementation header.
    /// The application's own associated constraints are preserved exactly.
    pub fn canonical_interface_application(&self, interface: &NominalTy) -> NominalTy {
        let TyKind::Trait(interface) = Ty::interface(interface.clone())
            .map_children(|ty| self.canonical_value_type(ty))
            .into_kind()
        else {
            unreachable!("interface application")
        };
        interface
    }

    /// Preserves exact value types, including nested interface applications.
    /// Associated projections remain unresolved; invalid interface ancestry or
    /// an exceeded type traversal limit produces an error type.
    pub fn canonical_value_type(&self, ty: &Ty) -> Ty {
        fn walk(catalog: &CatalogView<'_>, ty: &Ty, depth: usize, remaining: &mut usize) -> Ty {
            if depth > MAX_TYPE_DEPTH || *remaining == 0 {
                return Ty::error();
            }
            *remaining -= 1;
            let ty = ty.map_children(|child| walk(catalog, child, depth + 1, remaining));
            if let TyKind::Trait(interface) = ty.kind()
                && catalog
                    .trait_closure(interface, &ty, &Default::default())
                    .is_err()
            {
                return Ty::error();
            }
            ty
        }
        if !ty.contains_interface() {
            return ty.clone();
        }
        let mut remaining = MAX_TYPE_NODES;
        walk(self, ty, 0, &mut remaining)
    }
}
