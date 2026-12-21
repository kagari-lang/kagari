//! Reusable unoptimized scalar tails. The source walk selects already
//! checked direct calls, parameters and literals in evaluation order.
//! Every hit rebuilds the frame, source anchors and all planner effects.

use crate::source::lower::{
    MirLoweringError,
    instances::{Instance, InstancePlanner},
    state::FunctionLowerer,
    support::lower_scalar,
};
use blake3::Hasher;
use kagari_base::{identity::definition::DefinitionId, observe, span::Span};
use kagari_exec::{abi::representation::semantic_representation, canonical, record_io::Comparison};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::ExprId,
    item::function::{Function, FunctionKind},
};
use kagari_mir::{
    function::MirFunction,
    instruction::{CallTarget, Constant, Instruction, OperationResult, Terminator, ValueBuffer},
};
use kagari_sema::{
    callable::AppliedCallSignature,
    compile_input::body::{BodyRoot, CheckedBodyInput},
    db::persistence::DerivedQueries,
    resolver::resolved::ResolvedName,
    semantic::signatures::{FunctionImplementation, TypedFunction},
    typeck::table::CallTarget as CheckedTarget,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use postcard::{to_allocvec, to_io};
use serde::Serialize;
use std::slice;

type Digest = [u8; 32];

#[derive(Serialize)]
enum Operation {
    LoadConst(Constant),
    LoadParameter(u32),
    Call { target: Digest, arity: usize },
}

#[derive(Serialize)]
struct Step {
    operation: Operation,
    semantic: BuiltinType,
}

#[derive(Serialize)]
struct Record(Vec<Step>);

struct Direct {
    declaration: DefinitionId,
    signature: AppliedCallSignature,
    arguments: Vec<Ty>,
}

struct Site {
    span: Span,
    ty: Ty,
    direct: Option<Direct>,
}

pub(super) struct Query<'a> {
    session: &'a DerivedQueries,
    key: Digest,
    sites: Vec<Site>,
    expected: Record,
}

fn application(
    id: &DefinitionId,
    arguments: &[Ty],
    concrete: impl Fn(&Ty) -> Option<BuiltinType>,
) -> Option<Digest> {
    let mut hash = Hasher::new();
    hash.update(&DerivedQueries::declaration_key(id));
    canonical::write(&mut hash, &arguments.len()).ok()?;
    for argument in arguments {
        canonical::write(&mut hash, &concrete(argument)?).ok()?;
    }
    Some(*hash.finalize().as_bytes())
}

fn scalar(ty: &Ty) -> Option<BuiltinType> {
    match ty.kind() {
        TyKind::Builtin(BuiltinType::Never | BuiltinType::Unit | BuiltinType::String) => None,
        TyKind::Builtin(kind) => Some(*kind),
        _ => None,
    }
}

impl<'a> Query<'a> {
    pub(super) fn new(
        function: &Function,
        typed: &TypedFunction,
        input: CheckedBodyInput<'_>,
        instance: &Instance,
        planner: &InstancePlanner<'a>,
    ) -> Option<Self> {
        let session = planner.mir_session()?;
        let owner = &instance.key.declaration;
        if !session.contains(owner.module().package()) {
            return None;
        }
        observe::count("mir.session_functions", 1);
        if function.kind != FunctionKind::User
            || function.is_async
            || typed.implementation != FunctionImplementation::Script
            || typed.bounds.values().any(|bounds| !bounds.is_empty())
            || typed.params.len() > 64
            || typed.generic_params.len() > 64
            || instance.key.generated.is_some()
            || input
                .environment()
                .definition(ResolvedName::Function(function.id))?
                != owner
        {
            return None;
        }
        let BodyRoot::Block(block) = input.root() else {
            return None;
        };
        let block = input.block(block)?;
        if block.statements().len() != 0 {
            return None;
        }
        let tail = block.tail_expr()?;
        // Only builtin arguments are reusable. No portable identity is
        // needed here. Frame construction still admits the full application.
        let arguments = instance
            .key
            .arguments
            .iter()
            .map(scalar)
            .collect::<Option<Vec<_>>>()?;
        let slot = |ty: &Ty| match ty.kind() {
            TyKind::Parameter(p) if p.owner == owner.into() => {
                Some((Some(p.position), *arguments.get(p.position)?))
            }
            _ => Some((None, scalar(ty)?)),
        };
        let params = typed
            .params
            .iter()
            .map(|param| Some((&param.name, slot(&param.ty)?)))
            .collect::<Option<Vec<_>>>()?;
        let output = slot(&typed.return_type)?;
        let (sites, expected) = checked_steps(input, typed, tail, |ty| Some(slot(ty)?.1), planner)?;
        if !input
            .completion()
            .expression(tail, &planner.options.cancel)
            .ok()??
        {
            return None;
        }
        let inputs = (
            DerivedQueries::declaration_key(owner),
            arguments,
            params,
            output,
            &expected,
        );
        let mut hash = Hasher::new_derive_key("kagari scalar tail MIR");
        canonical::write(&mut hash, &inputs).ok()?;
        let key = *hash.finalize().as_bytes();
        observe::count("mir.supported_functions", 1);
        Some(Self {
            session,
            key,
            sites,
            expected,
        })
    }

    // Fit the complete current sequence to the stored lowering, including
    // operand order and float bits. Keep the validated steps for replay.
    fn matches(&self, bytes: &[u8]) -> bool {
        let mut comparison = Comparison::new(bytes);
        to_io(&self.expected, &mut comparison).is_ok() && comparison.matches()
    }

    pub(super) fn reusable(&self) -> bool {
        let _stage = observe::span("mir.lookup");
        let Some(bytes) = self.session.candidate(&self.key) else {
            return false;
        };
        observe::count("mir.candidates", 1);
        self.matches(bytes)
    }

    pub(super) fn record(&self, mir: &MirFunction, planner: &InstancePlanner<'_>) {
        if !self.session.may_encode(&self.key) {
            return;
        }
        let _stage = observe::span("mir.record");
        if let Some(record) = Record::capture(mir, planner, &self.sites)
            && let Ok(bytes) = to_allocvec(&record)
            && self.matches(&bytes)
        {
            observe::count("mir.encoded", 1);
            self.session.record(self.key, bytes);
        }
    }

    pub(super) fn replay(
        self,
        mut lowerer: FunctionLowerer<'_, '_>,
    ) -> Result<MirFunction, MirLoweringError> {
        let _stage = observe::span("mir.replay");
        let mut values = ValueBuffer::new();
        for (site, step) in self.sites.iter().zip(self.expected.0) {
            lowerer.planner.check()?;
            let value = lowerer.with_debug_span(site.span, |lowerer| {
                let semantic = Ty::builtin(step.semantic);
                let value = match step.operation {
                    Operation::LoadConst(value) => lowerer.lower_typed_constant(value, semantic),
                    Operation::LoadParameter(index) => {
                        let local = lowerer.function.params[index as usize].local;
                        lowerer.load_local(local)?
                    }
                    Operation::Call { arity, .. } => {
                        let call = site.direct.as_ref().expect("validated direct call");
                        let callee = lowerer.planner.direct_call(
                            call.declaration.clone(),
                            &call.arguments,
                            &call.signature,
                            &lowerer.instance.substitution,
                            site.span,
                        )?;
                        let args = values.drain(values.len() - arity..).collect();
                        let dst = lowerer.alloc_temp(semantic);
                        lowerer.emit(Instruction::Call {
                            dst: OperationResult::Value(dst),
                            callee,
                            args,
                        });
                        dst
                    }
                };
                lowerer.planner.record_layout_root(
                    &site.ty,
                    &lowerer.instance.substitution,
                    site.span,
                )?;
                if lowerer.register_type(value)? != &lowerer.semantic_type(&site.ty)? {
                    return Err(MirLoweringError::MissingBinding(
                        "checked expression result type",
                    ));
                }
                Ok(value)
            })?;
            values.push(value);
        }
        let [value] = values.as_slice() else {
            return Err(MirLoweringError::MissingBinding("checked scalar tail"));
        };
        // The implicit return uses the enclosing function's diagnostic span
        // for charging. It has no authored terminator span.
        lowerer.set_terminator(Terminator::Return(Some(*value)));
        lowerer.planner.check()?;
        let mir = lowerer.finish()?;
        self.session.promote(self.key);
        Ok(mir)
    }
}

// Visit the rightmost child first. Reversing the result puts every
// call after its arguments, with siblings in source order.
fn checked_steps(
    input: CheckedBodyInput<'_>,
    typed: &TypedFunction,
    tail: ExprId,
    concrete: impl Fn(&Ty) -> Option<BuiltinType>,
    planner: &InstancePlanner<'_>,
) -> Option<(Vec<Site>, Record)> {
    let environment = input.environment();
    let mut pending = vec![(tail, typed.return_type.clone())];
    let mut sites = Vec::new();
    let mut steps = Vec::new();
    while let Some((id, ty)) = pending.pop() {
        planner.options.cancel.check().ok()?;
        let semantic = concrete(&ty)?;
        let facts = input.expression_facts(id)?;
        if ty != facts.ty?
            || ty != facts.result_type?
            || facts.callable_conversion.is_some()
            || facts.interface_conversion.is_some()
            || facts.enumeration.is_some()
            || facts.associated_constant.is_some()
        {
            return None;
        }
        let span = input.expression_span(id)?;
        let mut direct = None;
        let operation = match input.expression(id)?.kind {
            ExprKind::Literal(_) if facts.call.is_none() => {
                Operation::LoadConst(lower_scalar(facts.scalar?.clone()))
            }
            ExprKind::Name { .. } if facts.call.is_none() && facts.scalar.is_none() => {
                let ResolvedName::Param(id) = facts.binding? else {
                    return None;
                };
                let index = typed.params.iter().position(|p| p.id == id && p.ty == ty)?;
                Operation::LoadParameter(index.try_into().ok()?)
            }
            ExprKind::Call { callee, args, .. } if facts.scalar.is_none() => {
                let call = facts.call?;
                let signature = call.signature?;
                if !matches!(input.expression(callee)?.kind, ExprKind::Name { .. })
                    || call.receiver.is_some()
                    || signature.params.len() != args.len()
                    || signature.return_type != ty
                {
                    return None;
                }
                let binding = input.expression_facts(callee)?.binding?;
                let target = match call.target {
                    CheckedTarget::Function(id) if binding == ResolvedName::Function(id) => {
                        let target = environment.signatures().function(id)?;
                        if target.implementation != FunctionImplementation::Script {
                            return None;
                        }
                        environment.definition(binding)?.clone()
                    }
                    CheckedTarget::SourceFunction(id)
                        if binding == ResolvedName::Definition(id.clone())
                            && planner.native_declaration(&id).is_none() =>
                    {
                        id
                    }
                    _ => return None,
                };
                let operation = Operation::Call {
                    target: application(&target, &call.type_arguments, &concrete)?,
                    arity: args.len(),
                };
                pending.extend(args.iter().zip(signature.params.iter().cloned()));
                direct = Some(Direct {
                    declaration: target,
                    signature,
                    arguments: call.type_arguments,
                });
                operation
            }
            _ => return None,
        };
        sites.push(Site { span, ty, direct });
        steps.push(Step {
            operation,
            semantic,
        });
    }
    sites.reverse();
    steps.reverse();
    Some((sites, Record(steps)))
}

impl Record {
    fn capture(mir: &MirFunction, planner: &InstancePlanner<'_>, sites: &[Site]) -> Option<Self> {
        let [block] = mir.blocks.as_slice() else {
            return None;
        };
        let Terminator::Return(Some(result)) = block.terminator.as_ref()? else {
            return None;
        };
        if mir.temps.len() != sites.len()
            || block.instructions.len() != sites.len()
            || mir.params.len() != mir.locals.len()
            || !block.parameters.is_empty()
            || block
                .instruction_spans
                .iter()
                .copied()
                .ne(sites.iter().map(|s| s.span))
            || block.terminator_span.is_some()
        {
            return None;
        }
        let mut values = ValueBuffer::new();
        let mut steps = Vec::with_capacity(sites.len());
        for instruction in &block.instructions {
            planner.options.cancel.check().ok()?;
            let (value, operation) = match instruction {
                Instruction::LoadConst { dst, constant } => {
                    (*dst, Operation::LoadConst(constant.clone()))
                }
                Instruction::LoadLocal { dst, local } => {
                    let index = mir.params.iter().position(|p| p.local == *local)?;
                    (*dst, Operation::LoadParameter(index.try_into().ok()?))
                }
                Instruction::Call {
                    dst: OperationResult::Value(dst),
                    callee,
                    args,
                } => {
                    let (id, arguments) = match callee {
                        CallTarget::Function(id) => {
                            let target = &planner.instances.get(id.index())?.key;
                            if target.generated.is_some() {
                                return None;
                            }
                            (&target.declaration, &target.arguments)
                        }
                        CallTarget::SourceFunction(target) => {
                            (&target.declaration, &target.arguments)
                        }
                        _ => return None,
                    };
                    let before = values.len().checked_sub(args.len())?;
                    if &values[before..] != args.as_slice() {
                        return None;
                    }
                    values.truncate(before);
                    (
                        *dst,
                        Operation::Call {
                            target: application(id, arguments, scalar)?,
                            arity: args.len(),
                        },
                    )
                }
                _ => return None,
            };
            let ty = mir.semantic.registers.get(&value.temp.index())?;
            if value.ty != semantic_representation(ty) {
                return None;
            }
            steps.push(Step {
                operation,
                semantic: scalar(ty)?,
            });
            values.push(value);
        }
        (values.as_slice() == slice::from_ref(result)).then_some(Self(steps))
    }
}
