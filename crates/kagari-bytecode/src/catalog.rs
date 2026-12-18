//! Independent admission of the compact module graph and its executable tables.

mod declarations;
mod exports;
pub(super) mod graph;
mod host_calls;
pub(super) mod interfaces;
mod storage;
pub(super) mod strings;

use self::{
    graph::{Graph, Work},
    interfaces::BoxingProofs,
    storage::Storage,
};
use crate::{
    program::{CompactFunction, CompactModule, CompactProgram},
    verify::{VerifiedVTableAbi, VerifyError},
    wire::archive::IntrinsicChecks,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry,
        bridges::ProtocolHelper,
        named::{NamedContract, NamedDeclaration},
        proofs::ProofCatalog,
    },
    layout::LayoutValidationError,
    native_import::{NativeImport, foundation::FoundationNative},
    updates::UpdateEvidence,
};
use kagari_types::{
    language::Protocol, ty::substitution::TypeTransformError, visibility::Visibility,
};

pub(super) struct AdmittedCatalog<'a> {
    pub(super) graph: Graph<'a>,
    pub(super) proofs: Vec<ProofCatalog<'a>>,
    pub(super) vtables: Vec<Vec<VerifiedVTableAbi>>,
}

pub(super) fn verify_product<'a>(
    program: &'a CompactProgram,
    evidence: &UpdateEvidence,
    checks: &IntrinsicChecks,
    cancel: &CancellationToken,
) -> Result<AdmittedCatalog<'a>, VerifyError> {
    let graph = Graph::new(program, cancel)?;
    let storage = Storage::new(program, &graph, cancel)?;
    declarations::unique_named(program, cancel)?;
    let proofs = declarations::proofs(program, cancel)?;
    let boxing = BoxingProofs::new(program, evidence, cancel)?;

    let mut work = Work::new(cancel);
    let mut bodies = vec![Vec::new(); program.modules.len()];
    for (index, body) in program.functions.iter().enumerate() {
        check(cancel)?;
        bodies[graph.owner(body.identity.module())?].push((index, body));
    }
    // The operand pass checks upcast positions in the same scopes as
    // supplier tables. Keep the charged index selections over shared records
    // through admission only. The root closure cannot prove a sibling's call.
    let mut scopes = Vec::with_capacity(program.modules.len());
    let mut vtables = Vec::with_capacity(program.modules.len());
    for (index, bodies) in bodies.iter().enumerate() {
        let scope = graph.scope(index);
        // Bound aggregate view setup before constructing the scoped selection.
        for &visible in scope {
            work.charge(
                proofs
                    .module_view_work(visible)
                    .ok_or(VerifyError::InvalidProduct("proof scope module"))?,
            )?;
        }
        let catalog = proofs
            .view(scope.iter().copied(), cancel)
            .map_err(type_error)?;
        require(
            catalog.overrides_valid(cancel).map_err(type_error)?,
            "trait overrides",
        )?;
        if !checks.reusable(index) {
            declarations::verify_intrinsic(&program.modules[index], cancel)?;
        }
        vtables.push(declarations::verify_module(
            &graph, index, bodies, &catalog, &storage, &boxing, cancel,
        )?);
        scopes.push(catalog);
    }
    let full = scopes
        .get(program.root.index())
        .ok_or(VerifyError::InvalidProduct("root module"))?;
    exports::verify(&graph, full, cancel)?;
    let vtables = interfaces::resolve_vtable_aliases(&graph, vtables, cancel)?;
    Ok(AdmittedCatalog {
        graph,
        proofs: scopes,
        vtables,
    })
}

pub(super) fn callee<'a>(
    graph: &Graph<'a>,
    caller: &ConcreteFunctionIdentity,
    owner: usize,
    target: u32,
) -> Result<&'a CompactFunction, VerifyError> {
    let callee = graph
        .program
        .functions
        .get(target as usize)
        .ok_or(VerifyError::InvalidProduct("direct call target index"))?;
    let invalid = "direct call target must be a synchronous named script body";
    let declaration = &callee.identity.declaration;
    let declaring_body_call = graph.named_value_access(caller, &callee.identity);
    require(
        !callee.is_async
            && (declaring_body_call
                || callee.identity.generated.is_none()
                    && (graph.named(declaration).is_some_and(direct_script)
                        || graph.inherited_method(declaration).is_some())),
        invalid,
    )?;
    let supplier = graph.owner(callee.identity.module())?;
    require(
        graph.scope(owner).contains(&supplier),
        "direct call target dependency",
    )?;
    require(
        graph.script_access(&callee.identity, owner, Some(caller)),
        "direct call target visibility",
    )?;
    Ok(callee)
}

pub(super) fn helper<'a>(
    graph: &Graph<'a>,
    owner: usize,
    target: u32,
) -> Result<&'a CompactFunction, VerifyError> {
    let body = graph
        .program
        .functions
        .get(target as usize)
        .ok_or(VerifyError::InvalidProduct("compact helper target index"))?;
    require(
        !body.is_async && protocol_helper(&body.identity, &graph.program.modules[owner].identity),
        "compact helper must be an exact local protocol body",
    )?;
    Ok(body)
}

pub(super) fn protocol_helper(identity: &ConcreteFunctionIdentity, owner: &ModuleIdentity) -> bool {
    identity.module() == owner
        && matches!(
            identity.generated.as_deref(),
            Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                protocol: Protocol::Hash | Protocol::PartialEq | Protocol::Debug,
                interface: None,
                ..
            }))
        )
}

/// Resolve an ordinary operand, never one of the separately verified Foundation intrinsics.
pub(super) fn ordinary_native<'a>(
    graph: &Graph<'a>,
    owner: usize,
    index: u32,
) -> Result<&'a NativeImport, VerifyError> {
    let import = graph.program.modules[owner]
        .native_imports
        .get(index as usize)
        .filter(|import| FoundationNative::for_id(&import.instance.declaration).is_none())
        .ok_or(VerifyError::InvalidProduct("ordinary native call import"))?;
    require(
        native_callable_access(graph, owner, &import.instance.declaration),
        "ordinary native call visibility or declaration owner",
    )?;
    Ok(import)
}

/// Resolve a reserved RangeBound application from the fixed owning module.
pub(super) fn range_bound_import(
    module: &CompactModule,
    index: u32,
) -> Result<&NativeImport, VerifyError> {
    module
        .native_imports
        .get(index as usize)
        .filter(|import| {
            matches!(
                FoundationNative::for_id(&import.instance.declaration),
                Some(FoundationNative::RangeBound(_))
            ) && FoundationNative::import_allowed(import, &module.identity)
        })
        .ok_or(VerifyError::InvalidProduct("RangeBound native import"))
}

/// Bare provider metadata can describe an import without granting a call route.
pub(super) fn native_callable_access(graph: &Graph<'_>, owner: usize, id: &DefinitionId) -> bool {
    (id.kind() == Some(DefinitionKind::Method) || id.parent().is_some_and(DefinitionId::is_root))
        && graph
            .named(id)
            .is_some_and(|record| graph.callable_access(record, owner))
}

/// A named local owns its own generic parameters. The caller must also
/// establish lexical visibility from the declaration's authored parent.
pub(super) fn local_script_arity(record: &NamedDeclaration) -> Option<usize> {
    let id = &record.declaration;
    let NamedContract::Function(function) = &record.contract else {
        return None;
    };
    (id.kind() == Some(DefinitionKind::Function)
        && id.occurrence() == Some(0)
        && matches!(
            id.parent().and_then(DefinitionId::kind),
            Some(
                DefinitionKind::Function
                    | DefinitionKind::Method
                    | DefinitionKind::Static
                    | DefinitionKind::Const
            )
        )
        && record.visibility == Visibility::Private
        && record.ambiguous_local_body.is_none()
        && function.implementation == CallableImplementation::Script
        && function
            .signature
            .generic_params
            .iter()
            .all(|param| param.owner.authored() == Some(id)))
    .then_some(function.signature.generic_params.len())
}

pub(super) fn direct_script(record: &NamedDeclaration) -> bool {
    let id = &record.declaration;
    id.occurrence() == Some(0)
        && match id.kind() {
            Some(DefinitionKind::Function) => id.depth() == 1,
            Some(DefinitionKind::Method) => {
                id.depth() == 2
                    && id
                        .parent()
                        .is_some_and(|parent| parent.kind() == Some(DefinitionKind::Impl))
            }
            _ => false,
        }
        && matches!(&record.contract, NamedContract::Function(decl)
            if decl.implementation == CallableImplementation::Script)
}

/// Live call requirements use the authored application even when the verified
/// body is placed in a different module.
pub(super) fn named_application(body: &ConcreteFunctionIdentity) -> ConcreteFunctionIdentity {
    if let Some(authored) = body.relocated_local() {
        ConcreteFunctionIdentity {
            declaration: authored.clone(),
            arguments: body.arguments.clone(),
            generated: None,
        }
    } else {
        body.clone()
    }
}

pub(super) fn check(cancel: &CancellationToken) -> Result<(), VerifyError> {
    cancel.check().map_err(|_| VerifyError::Cancelled)
}

pub(super) fn require(valid: bool, what: &'static str) -> Result<(), VerifyError> {
    if valid {
        Ok(())
    } else {
        Err(VerifyError::InvalidProduct(what))
    }
}

pub(super) fn reference_error(error: DefinitionReferenceError) -> VerifyError {
    match error {
        DefinitionReferenceError::Cancelled => VerifyError::Cancelled,
        DefinitionReferenceError::LimitExceeded => VerifyError::Limit("definition references"),
        DefinitionReferenceError::InvalidContract => {
            VerifyError::InvalidProduct("definition references")
        }
    }
}

fn type_error(error: TypeTransformError) -> VerifyError {
    match error {
        TypeTransformError::Cancelled => VerifyError::Cancelled,
        TypeTransformError::LimitExceeded => VerifyError::Limit("linked type proofs"),
        TypeTransformError::InvalidContract => VerifyError::InvalidProduct("linked type proofs"),
    }
}

fn layout_error(error: LayoutValidationError) -> VerifyError {
    match error {
        LayoutValidationError::Cancelled => VerifyError::Cancelled,
        LayoutValidationError::Limit { resource, .. } => VerifyError::Limit(resource),
        LayoutValidationError::Invalid => VerifyError::InvalidProduct("declarations or layout"),
    }
}
