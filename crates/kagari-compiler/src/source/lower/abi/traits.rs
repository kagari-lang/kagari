//! Trait declaration order paired with canonical checked member contracts.

use super::{abi_parameters, checked_bounds, const_abi_value, constraint_abi, method_abi};
use crate::source::admission::CheckedModule;
use kagari_exec::{
    declarations::{
        AssociatedConstDef, FnDecl, TraitDef,
        callable::{CallableImplementation, MethodPolicy},
    },
    exec_types::TraitContract,
};
use kagari_hir::{
    aggregates::traits::{MethodDefault, MethodSignature},
    declarations::DeclarationId,
    hir::item::behavior::TraitDef as HirTraitDef,
    resolver::resolved::ResolvedName,
    types::semantic::lower_type,
};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    ty::NominalTy,
};

/// A trait header retains its own associated projections. Body normalization may
/// select a blanket output; that describes an application, not the declared ABI.
pub(super) fn declared_method(module: &CheckedModule<'_>, method: &MethodSignature) -> FnDecl {
    if let Some(native) = module.admitted_native_declaration(&method.id) {
        return native.function.clone();
    }
    let environment = module.environment();
    let catalog = environment.aggregates();
    let value_type = |ty| lower_type(&catalog.canonical_value_type(ty));
    let implementation = match &method.default {
        None => CallableImplementation::Required,
        Some(MethodDefault::Script) => CallableImplementation::Script,
        Some(MethodDefault::Native) => CallableImplementation::Native(method.id.clone()),
    };
    FnDecl {
        implementation,
        host_policy: None,
        method_policy: MethodPolicy::default(),
        signature: FnSignatureCore {
            name: method.name.clone(),
            generic_params: abi_parameters(&method.generic_params),
            bounds: checked_bounds(catalog, &method.bounds),
            params: method
                .params
                .iter()
                .map(|param| Param {
                    name: param.name.clone(),
                    mutable: param.writeability.is_var(),
                    ty: value_type(&param.ty),
                })
                .collect(),
            return_type: value_type(&method.return_type),
        },
    }
}

pub(super) fn lower(module: &CheckedModule<'_>, header: &HirTraitDef) -> TraitContract {
    let environment = module.environment();
    let catalog = environment.aggregates();
    let declaration = environment
        .definition(ResolvedName::Trait(header.id))
        .expect("admitted trait identity");
    let signature = catalog
        .trait_(declaration)
        .expect("admitted trait contract");
    let declarations = environment.declarations();
    let abi = TraitDef {
        conversion_adapter: signature.conversion_adapter.clone(),
        associated_consts: header
            .associated_consts
            .iter()
            .map(|member| {
                let DeclarationId::Definition(declaration) = &declarations
                    .associated_const(member.name_ref)
                    .expect("admitted associated constant")
                    .id
                else {
                    unreachable!("associated constant identity")
                };
                let constant = &signature.associated_consts[declaration];
                AssociatedConstDef {
                    declaration: declaration.clone(),
                    ty: lower_type(&constant.ty),
                    default_value: member.initializer.map(|id| {
                        const_abi_value(
                            environment
                                .local_constant(id)
                                .expect("admitted default constant")
                                .value,
                        )
                    }),
                }
            })
            .collect(),
        supertraits: signature
            .supertraits
            .iter()
            .cloned()
            .map(|parent| constraint_abi(catalog, parent))
            .collect(),
        associated_types: header
            .associated_types
            .iter()
            .map(|member| {
                let DeclarationId::Definition(declaration) = &declarations
                    .associated_type(member.name_ref)
                    .expect("admitted associated type")
                    .id
                else {
                    unreachable!("associated type identity")
                };
                let inputs = signature.associated_type_parameters.get(declaration);
                let bounds: Vec<_> = signature.associated_types[declaration]
                    .iter()
                    .cloned()
                    .map(|constraint| constraint_abi(catalog, constraint))
                    .collect();
                AssociatedTypeDef {
                    declaration: declaration.clone(),
                    generic_params: inputs
                        .map(|inputs| abi_parameters(&inputs.parameters))
                        .unwrap_or_default(),
                    parameter_bounds: inputs
                        .map(|inputs| checked_bounds(catalog, &inputs.bounds))
                        .unwrap_or_default(),
                    bounds: NominalTy::normalize_bounds(bounds, &Default::default())
                        .expect("checked associated constraint identities"),
                }
            })
            .collect(),
        name: header.name.clone(),
        generic_params: abi_parameters(&signature.generic_params),
        bounds: checked_bounds(catalog, &signature.bounds),
        methods: header
            .methods
            .iter()
            .map(|method| {
                method_abi(
                    module,
                    &module.headers().functions[method.function.index()],
                    &signature.generic_params,
                    &signature.bounds,
                )
                .expect("admitted method contract")
            })
            .collect(),
    };
    TraitContract {
        declaration: declaration.clone(),
        abi,
    }
}
