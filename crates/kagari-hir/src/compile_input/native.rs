//! Checked authored callable signatures, independent of executable evidence.

use crate::{
    CheckedAnalysis,
    analysis::signatures::FileSignatures,
    compile_input::program::SourceInputError,
    declarations::Declarations,
    hir::item::{
        Item,
        function::{Function, FunctionImplementation as HirImplementation, FunctionKind},
    },
    lower::LoweredModule,
    resolver::resolved::ResolvedName,
    semantic::signatures::{FunctionImplementation, TypedFunction},
    typeck::{
        ModuleSignatures,
        native_contracts::{NativeProofError, NativeProofs},
    },
    types::{
        GenericParameterType, TypeId,
        semantic::{lower_nominal_type, lower_type},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_source::diagnostic::Severity;
use kagari_types::{
    callable::CallableKind,
    declaration::{FnDecl, FnSignatureCore, Param},
    ty::{GenericBound, GenericParam},
};

/// A local authored Native implementation and its checked signature facts.
///
/// This view retains the owning analysis and cannot be assembled from unrelated
/// headers, signatures or semantic environments. It carries no provider evidence.
pub struct AuthoredNative<'a> {
    module: &'a CheckedAnalysis,
    declaration: &'a DefinitionId,
    header: &'a Function,
    signature: &'a TypedFunction,
}

impl CheckedAnalysis {
    /// Finds a local authored Native by its exact declaration ID, not an inherited placement.
    ///
    /// Returns an error for a foreign, non-Native or incomplete declaration, or on cancellation.
    pub fn authored_native(
        &self,
        declaration: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<AuthoredNative<'_>, SourceInputError> {
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        let (header, signature) = authored_native(
            &self.lowered,
            &self.declarations,
            self.signatures.facts(),
            declaration,
        )?;
        let declaration = self
            .declarations
            .definition(ResolvedName::Function(header.id))
            .filter(|id| *id == declaration)
            .ok_or(SourceInputError::InvalidModule(
                "missing authored Native identity",
            ))?;
        Ok(AuthoredNative {
            module: self,
            declaration,
            header,
            signature,
        })
    }
}

impl<'a> AuthoredNative<'a> {
    /// Borrows the exact authored declaration ID, not a selected binding target.
    pub fn declaration(&self) -> &'a DefinitionId {
        self.declaration
    }

    /// Borrows the original authored function header in its owning lowering.
    pub fn header(&self) -> &'a Function {
        self.header
    }

    /// Borrows the original checked signature, before body normalization.
    pub fn signature(&self) -> &'a TypedFunction {
        self.signature
    }

    /// Projects the original checked signature for comparison with a provider declaration.
    /// The returned declaration has no provider policy or evidence.
    pub fn declared_signature(
        &self,
        cancel: &CancellationToken,
    ) -> Result<FnDecl, SourceInputError> {
        project_declared_signature(self.signature, cancel)
    }

    /// Projects the normalized semantic signature for executable admission.
    /// Retains written projections on trait methods and carries no provider evidence.
    pub fn normalized_signature(
        &self,
        cancel: &CancellationToken,
    ) -> Result<FnDecl, SourceInputError> {
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        let signature = self
            .module
            .typed
            .signatures()
            .function(self.header.id)
            .ok_or(SourceInputError::InvalidModule(
                "missing normalized Native signature",
            ))?;
        project_signature(
            self.module,
            self.declaration,
            self.header,
            signature,
            cancel,
        )
    }

    /// Opens a read-only proof scope using the original checked binders and written bounds.
    pub fn proofs<'b>(
        &'b self,
        cancel: &'b CancellationToken,
    ) -> Result<NativeProofs<'b>, NativeProofError> {
        NativeProofs::new(
            self.module,
            self.declaration,
            self.signature,
            self.module
                .lowered
                .module
                .item_site(Item::Function(self.header.id))
                .full,
            cancel,
        )
    }
}

/// Projects the checked signature of a local authored Native implementation.
///
/// `declaration` must name the actual function, trait default, or explicit impl
/// method in `file`, not an inherited placement. The returned `FnDecl` includes
/// enclosing binders and bounds for standalone callable verification. A nested
/// trait method instead takes that scope from the owner. The signature carries
/// neither the declaration ID nor executable evidence.
///
/// Returns an error for a foreign, non-Native or incomplete declaration, or on cancellation.
pub fn checked_native_signature(
    file: &FileSignatures,
    declaration: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<FnDecl, SourceInputError> {
    cancel.check().map_err(|_| SourceInputError::Cancelled)?;
    if file
        .diagnostics()
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        return Err(SourceInputError::InvalidModule(
            "provider source has signature diagnostics",
        ));
    }
    let (_, typed) = authored_native(
        file.lowered(),
        file.declarations(),
        file.signatures().facts(),
        declaration,
    )?;
    project_declared_signature(typed, cancel)
}

pub(super) fn authored_native<'a>(
    lowered: &'a LoweredModule,
    declarations: &Declarations,
    signatures: &'a ModuleSignatures,
    id: &DefinitionId,
) -> Result<(&'a Function, &'a TypedFunction), SourceInputError> {
    let invalid = || {
        SourceInputError::InvalidModule(
            "provider callable is not an authored Native implementation",
        )
    };
    let Some(ResolvedName::Function(function)) = declarations.definition_target(id) else {
        return Err(invalid());
    };
    let header = lowered
        .module
        .headers
        .functions
        .get(function.index())
        .ok_or_else(invalid)?;
    let typed = signatures
        .functions()
        .get(function.index())
        .filter(|signature| signature.id == function)
        .ok_or_else(invalid)?;
    let location = lowered
        .module
        .item_site(Item::Function(function))
        .name
        .and_then(|span| lowered.source.span(span));
    if header.id != function
        || !matches!(
            header.kind,
            FunctionKind::User | FunctionKind::TraitMethod | FunctionKind::ImplMethod
        )
        || header.is_async
        || !matches!(
            (header.implementation, typed.implementation),
            (HirImplementation::Native, FunctionImplementation::Native)
        )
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
    typed: &TypedFunction,
    cancel: &CancellationToken,
) -> Result<FnDecl, SourceInputError> {
    let unresolved = || SourceInputError::InvalidModule("unresolved callable signature");
    typed
        .return_type
        .check_resource_limits(cancel)
        .map_err(SourceInputError::invalid_evidence)?;
    if typed.return_type.is_unresolved() {
        return Err(unresolved());
    }
    let mut params = Vec::with_capacity(typed.params.len());
    for param in &typed.params {
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        param
            .ty
            .check_resource_limits(cancel)
            .map_err(SourceInputError::invalid_evidence)?;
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
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        if constraints.is_empty() {
            continue;
        }
        ty.check_resource_limits(cancel)
            .map_err(SourceInputError::invalid_evidence)?;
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
        signature: FnSignatureCore {
            name: typed.name.clone(),
            generic_params: parameters(&typed.generic_params),
            bounds: normalize_bounds(bounds, cancel)?,
            params,
            return_type: lower_type(&typed.return_type),
        },
        kind: CallableKind::Native,
    })
}

fn project_signature(
    module: &CheckedAnalysis,
    declaration: &DefinitionId,
    header: &Function,
    typed: &TypedFunction,
    cancel: &CancellationToken,
) -> Result<FnDecl, SourceInputError> {
    let catalog = &module.aggregates;
    let method = catalog.trait_method(declaration);
    if header.kind == FunctionKind::TraitMethod && method.is_none() {
        return Err(SourceInputError::InvalidModule(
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
    let value = |ty: &TypeId| lower_type(&catalog.canonical_value_type(ty));
    let call_type = |ty: &TypeId| {
        // Trait headers retain declared associated projections; other callables
        // use the same normalized surface as body type checking.
        if method.is_some() {
            value(ty)
        } else {
            value(&catalog.normalize_type(ty))
        }
    };
    let unresolved = || SourceInputError::InvalidModule("unresolved callable signature");
    result
        .check_resource_limits(cancel)
        .map_err(SourceInputError::invalid_evidence)?;
    if result.is_unresolved() {
        return Err(unresolved());
    }
    let lower_param = |name: &str, ty: &TypeId, mutable| {
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        ty.check_resource_limits(cancel)
            .map_err(SourceInputError::invalid_evidence)?;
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
                    lower_nominal_type(&catalog.canonical_interface_application(constraint))
                })
                .collect(),
        }),
        cancel,
    )?;
    Ok(FnDecl {
        signature: FnSignatureCore {
            name: name.clone(),
            generic_params: parameters(generic_params),
            bounds,
            params,
            return_type: call_type(result),
        },
        kind: CallableKind::Native,
    })
}

fn parameters(parameters: &[GenericParameterType]) -> Vec<GenericParam> {
    parameters
        .iter()
        .map(|param| GenericParam {
            owner: param.owner.clone(),
            position: param.position,
        })
        .collect()
}

fn normalize_bounds(
    bounds: impl IntoIterator<Item = GenericBound>,
    cancel: &CancellationToken,
) -> Result<Vec<GenericBound>, SourceInputError> {
    let bounds = GenericBound::normalize(bounds, cancel).map_err(|_| {
        if cancel.check().is_err() {
            SourceInputError::Cancelled
        } else {
            SourceInputError::InvalidModule("invalid checked Native bounds")
        }
    })?;
    Ok(bounds
        .into_iter()
        .filter(|bound| !bound.constraints.is_empty())
        .collect())
}
