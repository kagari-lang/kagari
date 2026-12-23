//! Inventory authored declarations before instance reachability removes templates.

use super::{
    abi_parameters, abi_type, checked_bounds, const_abi_value, constraint_abi, function_abi,
};
use crate::source::{
    admission::CheckedModule,
    lower::{MirLoweringError, instances::limit_diagnostic},
};
use kagari_exec::{
    declarations::ConstDef,
    exec_types::named::{
        AliasContract, ImplementationContract, NamedContract, NamedDeclaration,
        verify::signature_limit,
    },
};
use kagari_hir::hir::item::{
    Item,
    function::{Function, FunctionImplementation, FunctionKind},
};
use kagari_sema::{
    aggregates::CatalogView, compile_input::declarations::ImplementationInput,
    resolver::resolved::ResolvedName,
};
use kagari_types::{ty::Ty, visibility::Visibility};

pub(super) fn collect(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    selected: Option<&[Item]>,
) -> Result<Vec<NamedDeclaration>, MirLoweringError> {
    let headers = module.headers();
    let environment = module.environment();

    let declarations = environment.declarations();
    let definition = |name| {
        environment
            .definition(name)
            .expect("admitted authored declaration")
    };
    let mut records = Vec::new();
    let (mut functions, mut constants, mut aliases) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(selected) = selected {
        for item in selected {
            match *item {
                Item::Function(id) => functions.push(&headers.functions[id.index()]),
                Item::Const(id) => constants.push(&headers.consts[id.index()]),
                Item::TypeAlias(id) => aliases.push(&headers.type_aliases[id.index()]),
                Item::Trait(id) => {
                    let header = &headers.traits[id.index()];
                    functions.extend(
                        header
                            .methods
                            .iter()
                            .map(|method| &headers.functions[method.function.index()]),
                    );
                    constants.extend(
                        header
                            .associated_consts
                            .iter()
                            .filter_map(|member| member.initializer)
                            .map(|id| &headers.consts[id.index()]),
                    );
                }
                Item::Impl(id) => {
                    let header = &headers.impls[id.index()];
                    functions.extend(
                        header
                            .methods
                            .iter()
                            .map(|method| &headers.functions[method.function.index()]),
                    );
                    constants.extend(
                        header
                            .associated_consts
                            .iter()
                            .filter_map(|member| member.initializer)
                            .map(|id| &headers.consts[id.index()]),
                    );
                }
                _ => {}
            }
        }
    }
    let full = selected.is_none().then_some(headers);
    for function in functions
        .into_iter()
        .chain(full.into_iter().flat_map(|h| &h.functions))
    {
        records.push(function_record(module, catalog, function)?);
    }
    for item in constants
        .into_iter()
        .chain(full.into_iter().flat_map(|h| &h.consts))
    {
        let constant = environment
            .local_constant(item.id)
            .expect("admitted constant");
        records.push(NamedDeclaration {
            declaration: definition(ResolvedName::Const(item.id)).clone(),
            visibility: item.visibility,
            contract: NamedContract::Constant(ConstDef {
                name: item.name.clone(),
                ty: abi_type(catalog, constant.ty),
                value: const_abi_value(constant.value),
            }),
        });
    }
    for alias in aliases
        .into_iter()
        .chain(full.into_iter().flat_map(|h| &h.type_aliases))
    {
        let declaration = definition(ResolvedName::TypeAlias(alias.id));
        let template = declarations
            .imported_types()
            .alias(declaration)
            .expect("admitted normalized alias");
        records.push(NamedDeclaration {
            declaration: declaration.clone(),
            visibility: alias.visibility,
            contract: NamedContract::Alias(AliasContract {
                name: alias.name.clone(),
                generic_params: abi_parameters(&template.parameters),
                bounds: checked_bounds(catalog, &template.bounds),
                target: abi_type(catalog, &template.target),
            }),
        });
    }
    Ok(records)
}

pub(in crate::source::lower) fn defer(function: &Function) -> bool {
    matches!(
        function.kind,
        FunctionKind::User | FunctionKind::Local { .. }
    ) && function.implementation == FunctionImplementation::Script
}

pub(in crate::source::lower) fn function_record(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    function: &Function,
) -> Result<NamedDeclaration, MirLoweringError> {
    let contract = function_abi(module, catalog, function).expect("admitted function contract");
    if let Some((resource, limit)) = signature_limit(&contract) {
        let span = module
            .declaration_span(Item::Function(function.id))
            .expect("admitted function span");
        return Err(MirLoweringError::diagnostic(limit_diagnostic(
            resource, limit, span,
        )));
    }
    Ok(NamedDeclaration {
        declaration: module
            .environment()
            .definition(ResolvedName::Function(function.id))
            .expect("admitted function")
            .clone(),
        visibility: function.visibility,
        contract: NamedContract::Function(contract),
    })
}

pub(in crate::source) fn implementation(
    implementation: &ImplementationInput<'_>,
    catalog: &CatalogView<'_>,
) -> NamedDeclaration {
    NamedDeclaration {
        declaration: implementation.declaration.clone(),
        visibility: Visibility::Private,
        contract: NamedContract::Implementation(ImplementationContract {
            generic_params: abi_parameters(&implementation.generic_params),
            bounds: checked_bounds(catalog, &implementation.bounds),
            receiver: abi_type(catalog, implementation.receiver),
            trait_type: implementation
                .interface
                .map(|interface| Ty::interface(constraint_abi(catalog, interface.clone()))),
        }),
    }
}
