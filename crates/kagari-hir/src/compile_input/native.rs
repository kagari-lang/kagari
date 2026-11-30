//! Checked authored callable signatures, independent of executable evidence.

use crate::{
    CheckedAnalysis,
    analysis::signatures::FileSignatures,
    compile_input::program::AdmissionError,
    declarations::Declarations,
    hir::item::function::{Function, FunctionImplementation as HirImplementation, FunctionKind},
    lower::{LoweredModule, ModuleInputKind},
    resolver::resolved::ResolvedName,
    semantic::signatures::{FunctionImplementation, TypedFunction},
    typeck::ModuleSignatures,
    types::{
        GenericParameterType, TypeId,
        semantic::{lower_nominal_type, lower_type},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        metadata::DefinitionMetadata,
        table::{DefinitionId, DefinitionTable},
    },
};
use kagari_source::diagnostic::Severity;
use kagari_types::{
    callable::CallableImplementation,
    declaration::{FnDecl, Param},
    ty::{GenericBound, GenericParam},
};

/// Projects the checked signature of a local authored Native implementation.
///
/// `declaration` must name the actual function, trait default, or explicit impl
/// method in `file`, not an inherited placement. The returned `FnDecl` includes
/// enclosing binders and bounds for standalone callable verification. A method
/// nested in a portable member table instead takes that scope from the owner.
/// Host and receiver-loan policies are left empty for the provider to supply.
/// This is not executable evidence by itself.
///
/// Returns an error for a foreign, non-Native or incomplete declaration, or on cancellation.
pub fn checked_native_signature(
    file: &FileSignatures,
    declaration: DefinitionId,
    cancel: &CancellationToken,
) -> Result<DefinitionMetadata<FnDecl>, AdmissionError> {
    cancel.check().map_err(|_| AdmissionError::Cancelled)?;
    if file
        .diagnostics()
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        return Err(AdmissionError::InvalidModule(
            "provider source has signature diagnostics",
        ));
    }
    let (_, typed) = authored_native(
        file.lowered(),
        file.declarations(),
        file.signatures().facts(),
        declaration,
    )?;
    let signature = project_declared_signature(declaration, typed, file.definitions(), cancel)?;

    DefinitionMetadata::checked(file.definitions().clone(), signature, cancel)
        .map_err(AdmissionError::evidence_mapping)
}

pub(super) fn authored_native<'a>(
    lowered: &'a LoweredModule,
    declarations: &Declarations,
    signatures: &'a ModuleSignatures,
    id: DefinitionId,
) -> Result<(&'a Function, &'a TypedFunction), AdmissionError> {
    let invalid = || {
        AdmissionError::InvalidModule("provider callable is not an authored Native implementation")
    };
    let Some(ResolvedName::Function(function)) = declarations.definition_target(&id) else {
        return Err(invalid());
    };
    let header = lowered
        .module
        .functions
        .get(function.index())
        .ok_or_else(invalid)?;
    let typed = signatures
        .functions()
        .get(function.index())
        .filter(|signature| signature.id == function)
        .ok_or_else(invalid)?;
    let location = header
        .origin
        .source_span()
        .and(header.name_span)
        .and_then(|span| lowered.source.span(span));
    if lowered.input_kind != ModuleInputKind::Source
        || header.id != function
        || !matches!(
            header.kind,
            FunctionKind::User | FunctionKind::TraitMethod | FunctionKind::ImplMethod
        )
        || header.is_async
        || !matches!((&header.implementation, &typed.implementation),
            (HirImplementation::Native(input), FunctionImplementation::Native(checked)) if input == checked)
        || location.is_none()
        || declarations
            .target(ResolvedName::Function(function))
            .and_then(|site| site.source_location())
            != location
    {
        return Err(invalid());
    }
    Ok((header, typed))
}

pub(super) fn project_declared_signature(
    declaration: DefinitionId,
    typed: &TypedFunction,
    definitions: &DefinitionTable,
    cancel: &CancellationToken,
) -> Result<FnDecl, AdmissionError> {
    let unresolved = || AdmissionError::InvalidModule("unresolved callable signature");
    if typed.return_type.is_unresolved() {
        return Err(unresolved());
    }
    let mut params = Vec::with_capacity(typed.params.len());
    for param in &typed.params {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if param.ty.is_unresolved() {
            return Err(unresolved());
        }
        params.push(Param {
            name: param.name.clone(),
            ty: lower_type(&param.ty),
            mutable: param.writeability.is_var(),
        });
    }
    let mut bounds = Vec::new();
    for (ty, constraints) in &typed.bounds {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if constraints.is_empty() {
            continue;
        }
        if ty.is_unresolved()
            || constraints.iter().any(|constraint| {
                constraint
                    .arguments
                    .iter()
                    .chain(constraint.associated_types.values())
                    .any(TypeId::is_unresolved)
            })
        {
            return Err(unresolved());
        }
        bounds.push(GenericBound {
            ty: lower_type(ty),
            constraints: constraints.iter().map(lower_nominal_type).collect(),
        });
    }
    Ok(FnDecl {
        name: typed.name.clone(),
        implementation: CallableImplementation::Native(declaration),
        host_policy: None,
        method_policy: Default::default(),
        generic_params: abi_parameters(&typed.generic_params),
        bounds: normalize_bounds(bounds, definitions, cancel)?,
        params,
        return_type: lower_type(&typed.return_type),
    })
}

pub(super) fn project_signature(
    module: &CheckedAnalysis,
    declaration: DefinitionId,
    header: &Function,
    typed: &TypedFunction,
    cancel: &CancellationToken,
) -> Result<FnDecl, AdmissionError> {
    let catalog = &module.aggregates;
    let definitions = module.definitions();
    let method = catalog.trait_method(&declaration);
    if header.kind == FunctionKind::TraitMethod && method.is_none() {
        return Err(AdmissionError::InvalidModule(
            "missing checked trait method",
        ));
    }
    let (name, generic_params, bounds, result) = method.map_or(
        (
            &typed.name,
            &typed.generic_params,
            &typed.bounds,
            &typed.return_type,
        ),
        |method| {
            (
                &method.name,
                &method.generic_params,
                &method.bounds,
                &method.return_type,
            )
        },
    );
    let value = |ty: &TypeId| lower_type(&catalog.canonical_value_type(definitions, ty));
    let call_type = |ty: &TypeId| {
        // Trait headers retain declared associated projections; other callables
        // use the same normalized surface as body type checking.
        if method.is_some() {
            value(ty)
        } else {
            value(&catalog.normalize_type(definitions, ty))
        }
    };
    let unresolved = || AdmissionError::InvalidModule("unresolved callable signature");
    if result.is_unresolved() {
        return Err(unresolved());
    }
    let lower_param = |name: &str, ty: &TypeId, mutable| {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if ty.is_unresolved() {
            return Err(unresolved());
        }
        Ok(Param {
            name: name.into(),
            ty: call_type(ty),
            mutable,
        })
    };
    let params = if let Some(method) = method {
        method
            .params
            .iter()
            .map(|param| lower_param(&param.name, &param.ty, param.writeability.is_var()))
            .collect::<Result<_, _>>()?
    } else {
        typed
            .params
            .iter()
            .map(|param| lower_param(&param.name, &param.ty, param.writeability.is_var()))
            .collect::<Result<_, _>>()?
    };
    let bounds = normalize_bounds(
        bounds.iter().map(|(ty, constraints)| GenericBound {
            ty: value(ty),
            constraints: constraints
                .iter()
                .map(|constraint| {
                    lower_nominal_type(
                        &catalog.canonical_interface_application(definitions, constraint),
                    )
                })
                .collect(),
        }),
        definitions,
        cancel,
    )?;
    Ok(FnDecl {
        name: name.clone(),
        implementation: CallableImplementation::Native(declaration),
        host_policy: None,
        method_policy: Default::default(),
        generic_params: abi_parameters(generic_params),
        bounds,
        params,
        return_type: call_type(result),
    })
}

fn abi_parameters(parameters: &[GenericParameterType]) -> Vec<GenericParam> {
    parameters
        .iter()
        .map(|param| GenericParam {
            owner: param.owner,
            position: param.position,
        })
        .collect()
}

fn normalize_bounds(
    bounds: impl IntoIterator<Item = GenericBound>,
    definitions: &DefinitionTable,
    cancel: &CancellationToken,
) -> Result<Vec<GenericBound>, AdmissionError> {
    let bounds = GenericBound::normalize(bounds, definitions, cancel).map_err(|_| {
        if cancel.check().is_err() {
            AdmissionError::Cancelled
        } else {
            AdmissionError::InvalidModule("invalid checked Native bounds")
        }
    })?;
    Ok(bounds
        .into_iter()
        .filter(|bound| !bound.constraints.is_empty())
        .collect())
}
