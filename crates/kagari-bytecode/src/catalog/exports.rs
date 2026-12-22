//! Validate exact public applications and explicit launch authority. A module
//! or constant can be re-exported only after its owner exposes that object.

use super::{callee, check, check_modules, graph::Graph, ordinary_native, target};
use crate::{
    program::{
        CompactTarget,
        contract::{BodyRole, ExportTarget},
    },
    verify::{Rule, VerifyError},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use std::collections::HashSet;

#[derive(PartialEq, Eq, Hash)]
enum Namespace<'a> {
    Module,
    Value(&'a [Ty]),
    Type(&'a [Ty]),
    Member(&'a Ty, &'a [Ty]),
}

fn public_type(graph: &Graph<'_>, ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Trait(view) => graph
            .views
            .get(view)
            .is_some_and(|item| item.access == Visibility::Public),
        TyKind::Enum(_)
        | TyKind::Struct(_)
        | TyKind::ValueStruct(_)
        | TyKind::Host(_)
        | TyKind::NativeObject(_) => graph
            .layout(ty)
            .is_some_and(|item| item.access == Visibility::Public),
        _ => true,
    }
}

pub(super) fn verify(graph: &Graph<'_>, cancel: &CancellationToken) -> Result<(), VerifyError> {
    let program = graph.program;
    if let Some(entry) = program.entry {
        Rule::Type.require(
            program.functions.get(entry.index()).is_some_and(|body| {
                body.identity.module() == &program.modules[program.root.index()].identity
                    && body.role == BodyRole::Ordinary
                    && body.signature.params.is_empty()
            }),
            "invalid root entry",
        )?;
    }
    let mut modules = HashSet::new();
    let mut constants = HashSet::new();
    if let Some(patch) = graph.patch {
        modules.extend(patch.exposed.iter().copied());
        constants.extend(patch.constants.iter().copied());
    }
    for (owner, module) in program.modules.iter().enumerate() {
        for export in &module.exports {
            check(cancel)?;
            match export.target {
                ExportTarget::Module(id) if id.index() == owner => {
                    modules.insert(id);
                }
                ExportTarget::Constant(row) if row.owner.index() == owner => {
                    constants.insert(row);
                }
                _ => {}
            }
        }
    }
    // Member lookup has no module path component. Keep its namespace
    // global so the runtime cannot silently replace an earlier destination.
    let mut members = HashSet::new();
    check_modules(program, cancel, |owner, module| {
        let mut names = HashSet::new();
        for export in &module.exports {
            check(cancel)?;
            let invalid = "unavailable or private export";
            let namespace = match &export.target {
                ExportTarget::Module(id) => {
                    Rule::Link.require(
                        graph.visible(owner, id.index()) && modules.contains(id),
                        invalid,
                    )?;
                    Namespace::Module
                }
                ExportTarget::Function(id) => {
                    let body = callee(graph, owner, id.index() as u32)?;
                    Rule::Link.require(body.access == Visibility::Public, invalid)?;
                    Namespace::Value(&body.identity.arguments)
                }
                ExportTarget::Type { ty, inputs } => {
                    Rule::Link.require(public_type(graph, ty), invalid)?;
                    Namespace::Type(inputs)
                }
                ExportTarget::Constant(row) => {
                    Rule::Link.require(
                        constants.contains(row)
                            && graph.visible(owner, row.owner.index())
                            && program
                                .modules
                                .get(row.owner.index())
                                .and_then(|m| m.constants.get(row.index as usize))
                                .is_some(),
                        invalid,
                    )?;
                    Namespace::Value(&[])
                }
                ExportTarget::Static(row) => {
                    let module = program
                        .modules
                        .get(row.owner.index())
                        .ok_or(Rule::Link.invalid(invalid))?;
                    let cell = module
                        .statics
                        .get(row.index as usize)
                        .ok_or(Rule::Link.invalid(invalid))?;
                    Rule::Link.require(
                        graph.visible(owner, row.owner.index())
                            && cell.contract.supplier == module.identity
                            && cell.permitted.is_none()
                            && cell.contract.visibility == Visibility::Public,
                        invalid,
                    )?;
                    Namespace::Value(&cell.arguments)
                }
                ExportTarget::Native(row) => {
                    let native = ordinary_native(graph, row.owner.index(), row.index)?;
                    Rule::Link.require(
                        native.access == Visibility::Public
                            && graph.visible(owner, row.owner.index()),
                        invalid,
                    )?;
                    Namespace::Value(&native.instance.arguments)
                }
                ExportTarget::Member {
                    receiver,
                    arguments,
                    has_receiver,
                    target: binding,
                } => {
                    let signature = target(graph, owner, *binding)?;
                    Rule::Link.require(
                        public_type(graph, receiver)
                            && (!has_receiver || signature.params.first() == Some(receiver)),
                        "public member receiver",
                    )?;
                    let (access, key) = match binding {
                        CompactTarget::Function(id) => {
                            let body = callee(graph, owner, id.index() as u32)?;
                            (body.access, body.identity)
                        }
                        CompactTarget::Native(row) => {
                            let import = ordinary_native(graph, row.owner.index(), row.index)?;
                            (import.access, &import.instance)
                        }
                    };
                    Rule::Link.require(
                        key.module() == &module.identity
                            && access == Visibility::Public
                            && key.arguments.ends_with(arguments),
                        "member owner, visibility or arguments",
                    )?;
                    Namespace::Member(receiver, arguments)
                }
            };
            let scope = match namespace {
                Namespace::Member(..) => &mut members,
                _ => &mut names,
            };
            Rule::Type.require(
                !export.name.is_empty() && scope.insert((&export.name, namespace)),
                "ambiguous or empty public export",
            )?;
        }
        Ok(())
    })
}
