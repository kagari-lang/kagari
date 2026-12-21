//! Admission resolves concrete operands. It neither repeats source selection nor
//! accepts provider policy from the product.

mod definitions;
mod exports;
pub(super) mod graph;
pub(super) mod interfaces;

use self::graph::Graph;
use crate::{
    patch::{Operands, Reference},
    program::{
        CompactFunction, CompactModule, CompactProgram, CompactTarget,
        contract::{BodyRole, Native},
    },
    verify::{Record, Rule, VerifiedVTableAbi, VerifyError},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, native_import::foundation::FoundationNative,
};
use kagari_types::{callable::Signature, visibility::Visibility};

pub(super) struct AdmittedCatalog<'a> {
    pub(super) graph: Graph<'a>,
    pub(super) vtables: Vec<Vec<VerifiedVTableAbi>>,
}

pub(super) fn verify_product<'a>(
    program: &'a CompactProgram,
    patch: Option<(&'a [Reference], &'a Operands<'a>)>,
    cancel: &CancellationToken,
) -> Result<AdmittedCatalog<'a>, VerifyError> {
    let mut graph = Graph::new(program, patch, cancel)?;
    definitions::verify(&graph, cancel)?;
    let vtables = interfaces::resolve(&mut graph, cancel)?;
    exports::verify(&graph, cancel)?;
    Ok(AdmittedCatalog { graph, vtables })
}

/// Every directory pass uses the final module ordinal for diagnostics,
/// including passes over imported rows and modules without bodies.
fn check_modules<'a>(
    program: &'a CompactProgram,
    cancel: &CancellationToken,
    mut visit: impl FnMut(usize, &'a CompactModule) -> Result<(), VerifyError>,
) -> Result<(), VerifyError> {
    for (index, module) in program.modules.iter().enumerate() {
        check(cancel)?;
        visit(index, module).map_err(|error| error.at(Record::Module(index)))?;
    }
    Ok(())
}

/// An ordinary target can be a supplied body or an installed contract.
pub(super) struct Callee<'a> {
    pub(super) identity: &'a ConcreteFunctionIdentity,
    pub(super) signature: &'a Signature,
    pub(super) access: Visibility,
}

pub(super) fn callee<'a>(
    graph: &Graph<'a>,
    owner: usize,
    target: u32,
) -> Result<Callee<'a>, VerifyError> {
    let target = target as usize;
    let functions = &graph.program.functions;
    let (supplier, callee) = if let Some(body) = functions.get(target) {
        Rule::Link.require(
            body.role == BodyRole::Ordinary,
            "direct call requires an ordinary body",
        )?;
        (
            graph.body_owner(target),
            Callee {
                identity: &body.identity,
                signature: &body.signature,
                access: body.access,
            },
        )
    } else {
        let reference = graph
            .references
            .get(target - functions.len())
            .ok_or(Rule::Link.invalid("direct call target index"))?;
        (
            reference.owner.index(),
            Callee {
                identity: &reference.identity,
                signature: &reference.signature,
                access: reference.access,
            },
        )
    };
    Rule::Link.require(
        graph.visible(owner, supplier),
        "direct call target dependency",
    )?;
    Rule::Link.require(
        graph.permits(owner, supplier, callee.access),
        "direct call target visibility",
    )?;
    Ok(callee)
}

pub(super) fn helper<'a>(
    graph: &Graph<'a>,
    owner: usize,
    target: u32,
) -> Result<&'a CompactFunction, VerifyError> {
    graph
        .program
        .functions
        .get(target as usize)
        .filter(|body| {
            body.role == BodyRole::Helper
                && *body.identity.module() == graph.program.modules[owner].identity
        })
        .ok_or(Rule::Link.invalid("compact helper must be a local helper body"))
}

pub(super) fn ordinary_native<'a>(
    graph: &Graph<'a>,
    owner: usize,
    index: u32,
) -> Result<&'a Native, VerifyError> {
    graph
        .program
        .modules
        .get(owner)
        .and_then(|module| module.native_imports.get(index as usize))
        .filter(|import| FoundationNative::for_id(&import.instance.declaration).is_none())
        .ok_or(Rule::Link.invalid("ordinary native call import"))
}

pub(super) fn range_bound_import(
    module: &CompactModule,
    index: u32,
) -> Result<&Native, VerifyError> {
    module
        .native_imports
        .get(index as usize)
        .filter(|import| {
            FoundationNative::for_id(&import.instance.declaration).is_some()
                && *import.instance.module() == module.identity
        })
        .ok_or(Rule::Link.invalid("RangeBound native import"))
}

pub(super) fn target<'a>(
    graph: &Graph<'a>,
    caller: usize,
    target: CompactTarget,
) -> Result<&'a Signature, VerifyError> {
    match target {
        CompactTarget::Function(body) => Ok(callee(graph, caller, body.index() as u32)?.signature),
        CompactTarget::Native(row) => {
            let import = ordinary_native(graph, row.owner.index(), row.index)?;
            let owner = &graph.program.modules[row.owner.index()].identity;
            Rule::Link.require(
                graph.access(caller, owner, import.access),
                "Native target access",
            )?;
            Ok(&import.signature)
        }
    }
}

pub(super) fn check(cancel: &CancellationToken) -> Result<(), VerifyError> {
    cancel.check().map_err(|_| VerifyError::Cancelled)
}
