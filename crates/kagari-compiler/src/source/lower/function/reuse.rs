//! A single value instruction followed by a return of that same value.
//! The checked tail is the only source anchor. Recreate its frame and all
//! planner effects under the current budget before accepting a hit.

use crate::source::lower::{
    MirLoweringError,
    instances::{Instance, InstancePlanner},
    state::FunctionLowerer,
    support::lower_scalar,
};
use blake3::Hasher;
use kagari_base::{
    identity::{definition::DefinitionId, wire::PortableDefinitionTable},
    observe,
    span::Span,
};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    canonical,
    record_io::Comparison,
};
use kagari_hir::hir::{
    expr::ExprKind,
    item::function::{Function, FunctionKind},
};
use kagari_mir::{
    function::MirFunction,
    instruction::{CallTarget, Constant, Instruction, OperationResult, Terminator},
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
use postcard::{take_from_bytes, to_allocvec};
use serde::{Deserialize, Serialize};

type Digest = [u8; 32];

#[derive(Serialize, Deserialize)]
enum Operation {
    LoadConst(Constant),
    LoadParameter(u32),
    Call(Digest),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Record {
    operation: Operation,
    semantic: BuiltinType,
    representation: ValueType,
}

struct Direct {
    declaration: DefinitionId,
    signature: AppliedCallSignature,
}

pub(super) struct Query<'a> {
    session: &'a DerivedQueries,
    key: Digest,
    span: Span,
    ty: Ty,
    result: BuiltinType,
    operand: Vec<u8>,
    direct: Option<Direct>,
}

fn declaration(id: &DefinitionId) -> Option<Digest> {
    let portable = PortableDefinitionTable::encode([id]).ok()?;
    let mut hash = Hasher::new();
    canonical::write(&mut hash, &portable.table).ok()?;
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
        let span = input.expression_span(tail)?;
        let facts = input.expression_facts(tail)?;
        let ty = facts.ty?;
        if ty != typed.return_type
            || ty != facts.result_type?
            || facts.callable_conversion.is_some()
            || facts.interface_conversion.is_some()
            || facts.enumeration.is_some()
            || facts.associated_constant.is_some()
        {
            return None;
        }
        // Key both the authored parameter positions and the full concrete
        // application. Even an unused generic argument distinguishes bodies.
        let identity = instance
            .lower(planner.catalog, planner.options, span)
            .ok()?;
        let arguments = identity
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
        let output = slot(&ty)?;
        let mut direct = None;
        let operation = match input.expression(tail)?.kind {
            ExprKind::Literal(_) => Operation::LoadConst(lower_scalar(facts.scalar?.clone())),
            ExprKind::Name { .. } if facts.call.is_none() && facts.scalar.is_none() => {
                let ResolvedName::Param(id) = facts.binding? else {
                    return None;
                };
                let index = typed.params.iter().position(|p| p.id == id && p.ty == ty)?;
                Operation::LoadParameter(index as u32)
            }
            ExprKind::Call { callee, args, .. } if args.is_empty() && facts.scalar.is_none() => {
                let call = facts.call?;
                let CheckedTarget::Function(id) = call.target else {
                    return None;
                };
                let signature = call.signature?;
                let environment = input.environment();
                let target = environment.signatures().function(id)?;
                if !matches!(input.expression(callee)?.kind, ExprKind::Name { .. })
                    || input.expression_facts(callee)?.binding != Some(ResolvedName::Function(id))
                    || call.receiver.is_some()
                    || !call.type_arguments.is_empty()
                    || !signature.params.is_empty()
                    || signature.return_type != ty
                    || target.implementation != FunctionImplementation::Script
                    || !target.generic_params.is_empty()
                    || !target.params.is_empty()
                    || target.return_type != ty
                {
                    return None;
                }
                let id = environment.definition(ResolvedName::Function(id))?;
                direct = Some(Direct {
                    declaration: id.clone(),
                    signature,
                });
                Operation::Call(declaration(id)?)
            }
            _ => return None,
        };
        if !input
            .completion()
            .expression(tail, &planner.options.cancel)
            .ok()??
        {
            return None;
        }
        // Compare canonical bytes so signed zero and all float bits survive.
        let operand = canonical::bytes(&operation).ok()?;
        let inputs = (declaration(owner)?, arguments, params, output, &operand);
        let mut hash = Hasher::new_derive_key("kagari scalar return MIR");
        canonical::write(&mut hash, &inputs).ok()?;
        let key = *hash.finalize().as_bytes();
        observe::count("mir.supported_functions", 1);
        Some(Self {
            session,
            key,
            span,
            ty,
            result: output.1,
            operand,
            direct,
        })
    }

    fn matches(&self, record: &Record) -> bool {
        let mut comparison = Comparison::new(&self.operand);
        record.semantic == self.result
            && record.representation == semantic_representation(&Ty::builtin(self.result))
            && canonical::write(&mut comparison, &record.operation).is_ok()
            && comparison.matches()
    }

    pub(super) fn candidate(&self) -> Option<Record> {
        let _stage = observe::span("mir.lookup");
        let bytes = self.session.candidate(&self.key)?;
        if bytes.len() > 128 {
            return None;
        }
        observe::count("mir.candidates", 1);
        let (record, trailing) = take_from_bytes(bytes).ok()?;
        if !trailing.is_empty() {
            return None;
        }
        self.matches(&record).then_some(record)
    }

    pub(super) fn record(&self, mir: &MirFunction, planner: &InstancePlanner<'_>) {
        let _stage = observe::span("mir.record");
        if let Some(record) = Record::capture(mir, planner, self.span)
            && self.matches(&record)
            && let Ok(bytes) = to_allocvec(&record)
        {
            observe::count("mir.encoded", 1);
            self.session.record(self.key, bytes);
        }
    }

    pub(super) fn replay(
        &self,
        record: Record,
        mut lowerer: FunctionLowerer<'_, '_>,
    ) -> Result<MirFunction, MirLoweringError> {
        let _stage = observe::span("mir.replay");
        let value = lowerer.with_debug_span(self.span, |lowerer| {
            let semantic = Ty::builtin(record.semantic);
            let value = match record.operation {
                Operation::LoadConst(value) => lowerer.lower_typed_constant(value, semantic),
                Operation::LoadParameter(index) => {
                    let local = lowerer.function.params[index as usize].local;
                    lowerer.load_local(local)?
                }
                Operation::Call(_) => {
                    let call = self.direct.as_ref().expect("validated direct call");
                    let callee = lowerer.planner.direct_call(
                        call.declaration.clone(),
                        &[],
                        &call.signature,
                        &lowerer.instance.substitution,
                        self.span,
                    )?;
                    let dst = lowerer.alloc_temp(semantic);
                    lowerer.emit(Instruction::Call {
                        dst: OperationResult::Value(dst),
                        callee,
                        args: Default::default(),
                    });
                    dst
                }
            };
            lowerer.planner.record_layout_root(
                &self.ty,
                &lowerer.instance.substitution,
                self.span,
            )?;
            if lowerer.register_type(value)? != &lowerer.semantic_type(&self.ty)? {
                return Err(MirLoweringError::MissingBinding(
                    "checked expression result type",
                ));
            }
            Ok(value)
        })?;
        // The implicit return uses the enclosing function's diagnostic span
        // for charging. It has no authored terminator span.
        lowerer.set_terminator(Terminator::Return(Some(value)));
        lowerer.planner.check()?;
        let mir = lowerer.finish()?;
        self.session.promote(self.key);
        Ok(mir)
    }
}

impl Record {
    fn capture(mir: &MirFunction, planner: &InstancePlanner<'_>, span: Span) -> Option<Self> {
        let [block] = mir.blocks.as_slice() else {
            return None;
        };
        let [instruction] = block.instructions.as_slice() else {
            return None;
        };
        let Terminator::Return(Some(value)) = block.terminator.as_ref()? else {
            return None;
        };
        if mir.temps.len() != 1
            || mir.params.len() != mir.locals.len()
            || !block.parameters.is_empty()
            || block.instruction_spans != [span]
            || block.terminator_span.is_some()
        {
            return None;
        }
        let operation = match instruction {
            Instruction::LoadConst { dst, constant } if dst == value => {
                Operation::LoadConst(constant.clone())
            }
            Instruction::LoadLocal { dst, local } if dst == value => {
                let index = mir.params.iter().position(|p| p.local == *local)?;
                Operation::LoadParameter(index.try_into().ok()?)
            }
            Instruction::Call {
                dst: OperationResult::Value(dst),
                callee: CallTarget::Function(id),
                args,
            } if dst == value && args.is_empty() => {
                let target = &planner.instances.get(id.index())?.key;
                if target.generated.is_some() || !target.arguments.is_empty() {
                    return None;
                }
                Operation::Call(declaration(&target.declaration)?)
            }
            _ => return None,
        };
        Some(Self {
            operation,
            semantic: scalar(mir.semantic.registers.get(&value.temp.index())?)?,
            representation: value.ty,
        })
    }
}
