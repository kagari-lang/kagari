//! Source-independent declaration products from admitted semantic contracts.

#[cfg(test)]
mod authored_tests;
#[cfg(test)]
mod host_tests;
#[cfg(test)]
mod tests;

pub(in crate::source) mod named;
mod traits;
mod type_definitions;

use crate::source::{
    admission::CheckedModule,
    lower::{MirLoweringError, statics::static_contract},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::{
    declarations::{
        ConstDef, FnDecl,
        callable::{CallableImplementation, MethodPolicy},
        host::requires_host_policy,
    },
    exec_types::{
        InterfaceTable, ModuleContract, PublicItem, inherent::InherentTable, named::FunctionOrigin,
    },
};
use kagari_hir::hir::item::{
    Item,
    behavior::Impl,
    function::{Function, FunctionKind},
};
use kagari_sema::{
    aggregates::{CatalogView, traits::MethodDefault},
    compile_input::declarations::ImplementationInput,
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
    typeck::{GenericBounds, scalar::ScalarValue},
    types::{NamedGenericParam, TyExt},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::IntegerType,
    ty::{GenericBound, GenericParam, NominalTy, Ty, TyKind},
    visibility::Visibility,
};

// Versioned scalar encoding; float bits and UTF-8 byte length are explicit.
pub(in crate::source) fn const_abi_value(value: &ScalarValue) -> String {
    match value {
        ScalarValue::Unit => "const-v1:unit".to_owned(),
        ScalarValue::Bool(value) => format!("const-v1:bool:{}", u8::from(*value)),
        ScalarValue::Integer {
            value,
            ty: IntegerType::I32,
        } => format!("const-v1:i32:{value}"),
        ScalarValue::Integer { value, ty } => {
            format!(
                "const-v2:{}:{value}",
                Ty::builtin(ty.builtin_type()).display_name()
            )
        }
        ScalarValue::F32(value) => format!("const-v1:f32:{:08x}", value.to_bits()),
        ScalarValue::F64(value) => format!("const-v2:f64:{:016x}", value.to_bits()),
        ScalarValue::String(value) => format!("const-v1:str:{}:{value}", value.len()),
        ScalarValue::Char(value) => format!("const-v1:char:{:08x}", u32::from(*value)),
    }
}

pub(super) fn collect_module_abi(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
) -> Result<ModuleContract, MirLoweringError> {
    project(module, catalog, None, true)
}

pub(super) fn project(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    demand: Option<&[DefinitionId]>,
    initial: bool,
) -> Result<ModuleContract, MirLoweringError> {
    let headers = module.headers();
    let environment = module.environment();
    let mut public_items = Vec::new();
    let mut private_types = Vec::new();
    let mut trait_contracts = Vec::new();
    // Admission already indexed the authorized provider functions. Preserve
    // source order without inspecting every script signature on each edit.
    let mut natives = Vec::new();
    for native in initial
        .then(|| module.admitted_natives())
        .into_iter()
        .flatten()
    {
        let Some(ResolvedName::Function(id)) = environment
            .declarations()
            .definition_target(&native.declaration)
        else {
            return Err(MirLoweringError::MissingHostDeclaration(
                native.declaration.clone(),
            ));
        };
        natives.push((id, native));
    }
    natives.sort_unstable_by_key(|(id, _)| id.index());
    let mut selected = Vec::new();
    let mut implementations = Vec::new();
    let items = if let Some(demand) = demand {
        let declarations = environment.declarations();
        for owner in demand {
            let item = if owner.kind() == Some(DefinitionKind::Impl) {
                let id = declarations
                    .impl_target(owner)
                    .ok_or(MirLoweringError::MissingBinding("source implementation"))?;
                implementations.push(&headers.impls[id.index()]);
                Item::Impl(id)
            } else {
                match declarations.definition_target(owner) {
                    Some(ResolvedName::Struct(id)) => Item::Struct(id),
                    Some(ResolvedName::NativeType(id)) => Item::NativeType(id),
                    Some(ResolvedName::Enum(id)) => Item::Enum(id),
                    Some(ResolvedName::Trait(id)) => Item::Trait(id),
                    Some(ResolvedName::Const(id)) => Item::Const(id),
                    Some(ResolvedName::TypeAlias(id)) => Item::TypeAlias(id),
                    _ => return Err(MirLoweringError::MissingBinding("source declaration")),
                }
            };
            selected.push(item);
        }
        selected.extend(
            natives
                .iter()
                .filter(|(id, _)| headers.functions[id.index()].kind == FunctionKind::User)
                .map(|(id, _)| Item::Function(*id)),
        );
        &selected
    } else {
        &headers.items
    };
    for item in items {
        match *item {
            Item::Function(id) => {
                let function = &headers.functions[id.index()];
                if function.visibility == Visibility::Public && function.kind == FunctionKind::User
                {
                    public_items.push(PublicItem::Function(
                        function_abi(module, catalog, function).expect("admitted function"),
                    ));
                }
            }
            Item::Const(id) => {
                let item = &headers.consts[id.index()];
                if item.visibility == Visibility::Public {
                    let constant = environment.local_constant(id).expect("admitted constant");
                    public_items.push(PublicItem::Const(ConstDef {
                        name: item.name.clone(),
                        ty: abi_type(catalog, constant.ty),
                        value: const_abi_value(constant.value),
                    }));
                }
            }
            Item::Struct(_) | Item::Enum(_) | Item::NativeType(_) => {
                let (visibility, declaration) = type_definitions::lower(module, catalog, *item)?;
                if visibility == Visibility::Public {
                    public_items.push(PublicItem::Type(declaration.definition));
                } else {
                    private_types.push(declaration);
                }
            }
            Item::Trait(id) => {
                let item = &headers.traits[id.index()];
                let contract = traits::lower(module, catalog, item);
                if item.visibility == Visibility::Public {
                    public_items.push(PublicItem::Trait(contract.abi));
                } else {
                    trait_contracts.push(contract);
                }
            }
            Item::Static(id) => {
                if headers.statics[id.index()].visibility == Visibility::Public {
                    public_items.push(PublicItem::Static(static_contract(module, catalog, id)));
                }
            }
            Item::Module(_) | Item::Impl(_) | Item::TypeAlias(_) => {}
        }
    }
    let mut named_declarations =
        named::collect(module, catalog, demand.map(|_| selected.as_slice()));
    for header in implementations.into_iter().chain(
        demand
            .is_none()
            .then_some(&headers.impls)
            .into_iter()
            .flatten(),
    ) {
        let input = module
            .implementation(header.id)
            .map_err(|_| MirLoweringError::MissingBinding("checked implementation"))?;
        named_declarations.push(named::implementation(&input, catalog));
        let Some(_) = input.interface else {
            let methods = header
                .methods
                .iter()
                .filter_map(|method| {
                    let function = &headers.functions[method.function.index()];
                    (function.visibility == Visibility::Public)
                        .then(|| {
                            method_abi(
                                module,
                                catalog,
                                function,
                                &input.generic_params,
                                &input.bounds,
                            )
                        })
                        .flatten()
                })
                .collect::<Vec<_>>();
            if !methods.is_empty() {
                public_items.push(PublicItem::InherentTable(Box::new(InherentTable {
                    declaration: input.declaration.clone(),
                    name: environment.declarations().display_type(input.receiver),
                    generic_params: abi_parameters(&input.generic_params),
                    bounds: checked_bounds(catalog, &input.bounds),
                    for_type: abi_type(catalog, input.receiver),
                    methods,
                })));
            }
            continue;
        };
        public_items.push(PublicItem::InterfaceTable(Box::new(implementation_table(
            module, catalog, header, &input,
        ))));
    }

    let native_declarations: Vec<_> = natives
        .into_iter()
        .map(|(_, native)| native.clone())
        .collect();
    for native in &native_declarations {
        if native.function.host_policy.is_none() && requires_host_policy(&native.function) {
            let path = native.declaration.clone();
            return Err(MirLoweringError::MissingHostPassingPolicy(path));
        }
    }
    Ok(ModuleContract {
        named_declarations,
        function_origins: Vec::new(),
        // Requirements are linked against checked owners after MIR uses are known.
        native_declarations,
        public_items,
        private_types,
        trait_contracts,
    })
}

fn implementation_table(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    header: &Impl,
    input: &ImplementationInput<'_>,
) -> InterfaceTable {
    let environment = module.environment();
    let interface = input.interface.expect("checked trait implementation");
    let trait_type = Ty::interface(interface.clone());
    InterfaceTable {
        method_origins: implementation_origins(module, catalog, header),
        associated_consts: header
            .associated_consts
            .iter()
            .map(|member| {
                let constant = environment
                    .local_constant(member.initializer.expect("impl initializer"))
                    .expect("admitted constant");
                ConstDef {
                    name: member.name.clone(),
                    ty: (constant.ty).clone(),
                    value: const_abi_value(constant.value),
                }
            })
            .collect(),
        key: input.declaration.clone().into(),
        name: format!(
            "{} as {}",
            environment.declarations().display_type(input.receiver),
            environment.declarations().display_type(&trait_type)
        ),
        generic_params: abi_parameters(&input.generic_params),
        bounds: checked_bounds(catalog, &input.bounds),
        trait_type: trait_type.map_children(|ty| catalog.canonical_value_type(ty)),
        for_type: abi_type(catalog, input.receiver),
        methods: implementation_methods_abi(module, catalog, header, input),
    }
}

fn implementation_methods_abi(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    item: &Impl,
    owner: &ImplementationInput<'_>,
) -> Vec<FnDecl> {
    let mut result = item
        .methods
        .iter()
        .filter_map(|method| {
            module
                .headers()
                .functions
                .get(method.function.index())
                .and_then(|function| {
                    method_abi(
                        module,
                        catalog,
                        function,
                        &owner.generic_params,
                        &owner.bounds,
                    )
                })
        })
        .collect::<Vec<_>>();
    let implementation = catalog
        .implementation_signature(
            module
                .environment()
                .declarations()
                .impl_identity(item.id)
                .expect("impl identity"),
        )
        .expect("impl signature");
    let defaults = catalog
        .implementation_methods(implementation)
        .into_iter()
        .filter_map(|target| {
            catalog
                .default_method(&target)
                .map(|(implementation, method)| (target, implementation, method))
        })
        .collect::<Vec<_>>();
    for (target, implementation, method) in defaults {
        assert_eq!(
            method.default,
            Some(MethodDefault::Script),
            "admitted default"
        );
        let contract = catalog
            .trait_(&method.owner)
            .expect("default trait contract");
        let method_params = &method.generic_params[contract.generic_params.len()..];
        let own = method_params.iter().enumerate().map(|(position, param)| {
            (
                param.clone(),
                Ty::parameter(GenericParam {
                    owner: (&target).into(),
                    position,
                }),
            )
        });
        let substitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(implementation.trait_type.arguments.iter().cloned())
            .chain(own)
            .collect();
        let apply = |ty: &Ty| {
            ty.with_self(&method.owner, &implementation.for_type)
                .substitute(&substitution)
                .with_associated_types(&implementation.trait_type, &implementation.for_type)
        };
        let normalize = |ty: &Ty| abi_type(catalog, &apply(ty));
        let bounds = method
            .bounds
            .iter()
            .map(|(ty, constraints)| GenericBound {
                ty: normalize(ty),
                constraints: constraints
                    .iter()
                    .filter(|constraint| {
                        !contract
                            .bounds
                            .get(ty)
                            .is_some_and(|inherited| inherited.contains(constraint))
                    })
                    .map(|constraint| {
                        let TyKind::Trait(ty) = catalog
                            .normalize_type(&apply(&Ty::interface(constraint.clone())))
                            .into_kind()
                        else {
                            unreachable!("trait bound");
                        };
                        constraint_abi(catalog, ty)
                    })
                    .collect(),
            })
            .collect();
        result.push(FnDecl {
            host_policy: None,
            method_policy: MethodPolicy::default(),
            implementation: CallableImplementation::Script,
            signature: FnSignatureCore {
                name: method.name.clone(),
                generic_params: method_params
                    .iter()
                    .enumerate()
                    .map(|(position, _)| GenericParam {
                        owner: (&target).into(),
                        position,
                    })
                    .collect(),
                bounds: canonical_bounds(bounds),
                params: method
                    .params
                    .iter()
                    .map(|param| Param {
                        name: param.name.clone(),
                        ty: normalize(&param.ty),
                        mutable: param.writeability.is_var(),
                    })
                    .collect(),
                return_type: normalize(&method.return_type),
            },
        });
    }
    result
}

fn function_abi(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    function: &Function,
) -> Option<FnDecl> {
    let environment = module.environment();
    let typed = environment.signatures().function(function.id)?;
    let declaration = environment.definition(ResolvedName::Function(function.id))?;
    if let Some(native) = module.admitted_native_declaration(declaration) {
        return Some(native.function.clone());
    }
    if let Some(method) = catalog.trait_method(declaration) {
        return Some(traits::declared_method(catalog, method));
    }
    Some(FnDecl {
        host_policy: None,
        method_policy: MethodPolicy::default(),
        implementation: match &typed.implementation {
            FunctionImplementation::Required => CallableImplementation::Required,
            FunctionImplementation::Script => CallableImplementation::Script,
            FunctionImplementation::Native => CallableImplementation::Native(declaration.clone()),
        },
        signature: FnSignatureCore {
            name: typed.name.clone(),
            generic_params: abi_parameters(&typed.generic_params),
            bounds: checked_bounds(catalog, &typed.bounds),
            params: typed
                .params
                .iter()
                .map(|param| Param {
                    name: param.name.clone(),
                    ty: abi_type(catalog, &param.ty),
                    mutable: param.writeability.is_var(),
                })
                .collect(),
            return_type: abi_type(catalog, &typed.return_type),
        },
    })
}

fn implementation_origins(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    header: &Impl,
) -> Vec<FunctionOrigin> {
    let environment = module.environment();
    let signature = catalog
        .implementation_signature(
            environment
                .declarations()
                .impl_identity(header.id)
                .expect("checked impl identity"),
        )
        .expect("checked impl");
    catalog
        .implementation_methods(signature)
        .into_iter()
        .filter_map(|placement| {
            catalog
                .default_method(&placement)
                .map(|(_, method)| FunctionOrigin {
                    placement,
                    authored: method.id.clone(),
                })
        })
        .collect()
}

fn abi_type(catalog: &CatalogView<'_>, ty: &Ty) -> Ty {
    catalog.canonical_value_type(&catalog.normalize_type(ty))
}

fn method_abi(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    function: &Function,
    outer: &[NamedGenericParam],
    bounds: &GenericBounds,
) -> Option<FnDecl> {
    let mut method = function_abi(module, catalog, function)?;
    let guaranteed = checked_bounds(catalog, bounds);
    method
        .signature
        .remove_enclosing_scope(&abi_parameters(outer), &guaranteed);
    Some(method)
}

fn abi_parameters(params: &[NamedGenericParam]) -> Vec<GenericParam> {
    params
        .iter()
        .map(|param| GenericParam {
            owner: param.owner.clone(),
            position: param.position,
        })
        .collect()
}

fn constraint_abi(catalog: &CatalogView<'_>, target: NominalTy) -> NominalTy {
    catalog.canonical_interface_application(&target)
}

pub(super) fn checked_bounds(
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
) -> Vec<GenericBound> {
    canonical_bounds(
        bounds
            .iter()
            .map(|(param, targets)| GenericBound {
                ty: catalog.canonical_value_type(param),
                constraints: targets
                    .iter()
                    .cloned()
                    .map(|target| constraint_abi(catalog, target))
                    .collect(),
            })
            .collect(),
    )
}

fn canonical_bounds(bounds: Vec<GenericBound>) -> Vec<GenericBound> {
    GenericBound::normalize(bounds, &Default::default())
        .expect("checked ABI bound identities and type limits")
        .into_iter()
        .filter(|bound| !bound.constraints.is_empty())
        .collect()
}
