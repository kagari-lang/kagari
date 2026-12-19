//! Close projected supertraits and slot types while Sema's checked scope is
//! available. A type-only export can require a view without constructing a box.
use super::{executable::Requirements, update_requests::RequestQueue};
use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
};
use kagari_bytecode::evidence::Demands;
use kagari_mir::program::records::InterfaceView;
use kagari_sema::{
    aggregates::CatalogView,
    program::exports::TypeExport,
    types::{TyExt, TypeSubstitution},
};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::{BTreeMap, HashSet, VecDeque};

#[derive(Default)]
pub(super) struct Views {
    seen: HashSet<Ty>,
    pending: VecDeque<Ty>,
    retained: HashSet<NominalTy>,
    pub closed: BTreeMap<NominalTy, InterfaceView>,
}

impl Views {
    pub fn exports(&mut self, compilation: &CheckedCompilation<'_>) {
        for export in compilation
            .exports()
            .namespaces()
            .values()
            .flat_map(|ns| ns.types.values())
        {
            if let TypeExport::Closed(ty) = export {
                self.add(ty);
            }
        }
    }

    pub fn retained(&mut self, demands: &Demands) {
        for ty in &demands.layouts {
            if let TyKind::Trait(view) = ty.kind() {
                self.retained.insert(view.clone());
            }
            self.add(ty);
        }
        for (_, row) in &demands.dispatch {
            self.add(&row.receiver);
            self.add(&Ty::interface(row.view.clone()));
        }
    }

    pub fn add(&mut self, ty: &Ty) {
        if ty.contains_interface() && ty.is_concrete() && self.seen.insert(ty.clone()) {
            self.pending.push_back(ty.clone());
        }
    }

    pub fn close(
        &mut self,
        compilation: &CheckedCompilation<'_>,
        root: &CatalogView<'_>,
        options: &MirLoweringOptions,
        required: &mut Requirements,
        requests: &mut RequestQueue,
    ) -> Result<(), MirLoweringError> {
        while let Some(ty) = self.pending.pop_front() {
            options
                .cancel
                .check()
                .map_err(|_| MirLoweringError::Cancelled)?;
            if !ty.within_wire_limits() {
                return Err(MirLoweringError::ImplementationSearchLimitExceeded);
            }
            ty.for_each_child(|child| self.add(child));
            let TyKind::Trait(view) = ty.kind() else {
                continue;
            };
            // A relocated body can use declarations private to its owner.
            let local;
            let catalog = if root.trait_(&view.declaration).is_some() {
                root
            } else {
                local = compilation
                    .module(view.declaration.module())
                    .ok_or(MirLoweringError::MissingBinding("interface owner"))?
                    .environment()
                    .aggregates()
                    .scope(&options.cancel)?;
                &local
            };
            let contract =
                catalog
                    .trait_(&view.declaration)
                    .ok_or(MirLoweringError::MissingBinding(
                        "value interface declaration",
                    ))?;
            // A published view can outlive its last caller or box.
            if self.retained.contains(view) {
                options.check_application(
                    catalog,
                    &contract.generic_params,
                    &contract.bounds,
                    &view.arguments,
                )?;
            } else if contract.generic_params.len() != view.arguments.len() {
                return Err(MirLoweringError::MissingBinding(
                    "value interface arguments",
                ));
            }
            let substitution: TypeSubstitution = contract
                .generic_params
                .iter()
                .cloned()
                .zip(view.arguments.iter().cloned())
                .collect();
            let receiver = Ty::self_type(view.declaration.clone());
            let mut apply = |template: &Ty| -> Result<Ty, MirLoweringError> {
                options
                    .cancel
                    .check()
                    .map_err(|_| MirLoweringError::Cancelled)?;
                let source = template
                    .substitute(&substitution)
                    .with_associated_types(view, &receiver)
                    .with_self(&view.declaration, &ty);
                let result = options.resolve_application(catalog, &source)?;
                if !result.is_concrete() {
                    return Err(MirLoweringError::MissingBinding(
                        "unresolved interface component",
                    ));
                }
                // Substitution can grow applications through interface slots.
                // Bound each application before adding it to the worklist.
                if !result.within_wire_limits() {
                    return Err(MirLoweringError::ImplementationSearchLimitExceeded);
                }
                // A generic aggregate can hide a further view in a field
                // even when the slot itself required no projection.
                required.evidence(view.declaration.module(), &result, &options.cancel)?;
                let mut stack = vec![result.clone()];
                while let Some(item) = stack.pop() {
                    options
                        .cancel
                        .check()
                        .map_err(|_| MirLoweringError::Cancelled)?;
                    item.for_each_child(|nested| stack.push(nested.clone()));
                    if matches!(item.kind(), TyKind::Struct(_) | TyKind::Enum(_)) {
                        requests.layout(item)?;
                    }
                }
                self.add(&result);
                Ok(result)
            };
            let mut parents = Vec::with_capacity(contract.supertraits.len());
            for parent in &contract.supertraits {
                let TyKind::Trait(parent) = apply(&Ty::interface(parent.clone()))?.into_kind()
                else {
                    return Err(MirLoweringError::MissingBinding("parent interface"));
                };
                parents.push(parent);
            }
            let mut slots = Vec::with_capacity(contract.methods.len());
            for method in &contract.methods {
                let params = method
                    .params
                    .iter()
                    .skip(1)
                    .map(|param| apply(&param.ty))
                    .collect::<Result<Vec<_>, _>>()?;
                slots.push(Signature {
                    params,
                    result: apply(&method.return_type)?,
                });
            }
            self.closed
                .insert(view.clone(), InterfaceView { parents, slots });
        }
        Ok(())
    }
}
