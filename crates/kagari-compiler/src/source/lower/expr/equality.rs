use crate::source::lower::{
    MirLoweringError, instances::selection::ProtocolPlan, state::FunctionLowerer,
    support::impossible_product,
};
use blake3::Hasher;
use kagari_base::identity::{
    references::{DefinitionReferenceError, DefinitionReferences},
    wire::{PortableDefinitionError, PortableDefinitionTable},
};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive, canonical, declarations::wire::leaf::NominalTyRecord,
    operations::BinaryOp,
};
use kagari_sema::{language::semantics::ordering_type, types::TyExt};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind, substitution::MAX_TYPE_NODES},
};

use kagari_mir::instruction::{
    CallTarget, Constant, Instruction, MirValue, OperationResult, Terminator, ValueBuffer,
};
use std::{collections::HashSet, mem};

fn protocol_result(protocol: Protocol) -> BuiltinType {
    match protocol {
        Protocol::PartialEq => BuiltinType::Bool,
        Protocol::Debug => BuiltinType::String,
        _ => BuiltinType::I64,
    }
}

impl FunctionLowerer<'_, '_> {
    pub(crate) fn emit_intrinsic(
        &mut self,
        intrinsic: RuntimePrimitive,
        args: &[MirValue],
    ) -> Result<MirValue, MirLoweringError> {
        let ty = match intrinsic {
            RuntimePrimitive::ValuePartialCmp | RuntimePrimitive::ValueCmp => {
                let ty = ordering_type(
                    self.planner.catalog,
                    intrinsic == RuntimePrimitive::ValuePartialCmp,
                );
                self.planner.encode_type(&ty)
            }
            RuntimePrimitive::ValueEq => Ty::builtin(BuiltinType::Bool),
            RuntimePrimitive::ValueHash => Ty::builtin(BuiltinType::I64),
            RuntimePrimitive::ValueDebug
            | RuntimePrimitive::ValueDisplay
            | RuntimePrimitive::StringPartsJoin => Ty::builtin(BuiltinType::String),
            RuntimePrimitive::Assert => Ty::builtin(BuiltinType::Unit),
        };
        let dst = self.alloc_temp(ty)?;
        self.emit(Instruction::Call {
            dst: OperationResult::Value(dst),
            callee: CallTarget::RuntimePrimitive(intrinsic),
            args: args.iter().copied().collect(),
        });
        Ok(dst)
    }

    pub(crate) fn lower_protocol(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
        args: &[MirValue],
        depth: usize,
    ) -> Result<MirValue, MirLoweringError> {
        let plan = self
            .planner
            .protocol_plan(protocol, ty, &self.implementation_bounds)?;
        self.lower_planned_protocol(protocol, ty, args, depth, plan)
    }

    pub(super) fn lower_planned_protocol(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
        args: &[MirValue],
        depth: usize,
        plan: ProtocolPlan,
    ) -> Result<MirValue, MirLoweringError> {
        // Structural protocols lower inline for equality or into a reusable
        // helper for hashing and Debug. Any selected member method is still an
        // ordinary call that resolves to its current implementation.
        if matches!(protocol, Protocol::Hash | Protocol::Debug)
            && matches!(plan, ProtocolPlan::Members)
        {
            let function = self.planner.enqueue_protocol(
                &self.instance,
                protocol,
                ty,
                self.function.debug.source_span,
            )?;
            let dst = self.alloc_builtin(protocol_result(protocol))?;
            self.emit(Instruction::Call {
                dst: OperationResult::Value(dst),
                callee: CallTarget::Function(function),
                args: args.iter().copied().collect(),
            });
            Ok(dst)
        } else {
            self.emit_protocol_plan(protocol, ty, args, depth, plan)
        }
    }

    pub(crate) fn lower_protocol_body(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
        args: &[MirValue],
        depth: usize,
    ) -> Result<MirValue, MirLoweringError> {
        let plan = self
            .planner
            .protocol_plan(protocol, ty, &self.implementation_bounds)?;
        self.emit_protocol_plan(protocol, ty, args, depth, plan)
    }

    fn emit_protocol_plan(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
        args: &[MirValue],
        depth: usize,
        plan: ProtocolPlan,
    ) -> Result<MirValue, MirLoweringError> {
        self.planner.check()?;
        if depth > self.planner.options.max_type_depth {
            return Err(MirLoweringError::UnsupportedExpr(
                "protocol composition exceeds type depth limit",
            ));
        }

        if matches!(plan, ProtocolPlan::Primitive) {
            return match protocol {
                Protocol::PartialEq => {
                    let dst = self.alloc_builtin(BuiltinType::Bool)?;
                    self.emit(Instruction::Binary {
                        dst,
                        op: BinaryOp::Eq,
                        lhs: args[0],
                        rhs: args[1],
                    });
                    Ok(dst)
                }
                Protocol::Debug => self.emit_intrinsic(RuntimePrimitive::ValueDebug, args),
                _ => self.emit_intrinsic(RuntimePrimitive::ValueHash, args),
            };
        }
        match plan {
            ProtocolPlan::Method { interface, method } => self
                .lower_applied_operator(interface, ty.clone(), &method, args)?
                .required("equality or hash result"),
            ProtocolPlan::Primitive => unreachable!(),
            ProtocolPlan::Members => match ty.kind() {
                TyKind::Tuple(members) => {
                    let mut inputs = Vec::new();
                    for (index, member) in members.iter().enumerate() {
                        let index =
                            self.lower_constant(Constant::I32(index as i32), BuiltinType::I32)?;
                        let mut values = Vec::new();
                        for base in args {
                            let dst = self.alloc_temp(self.semantic_type(member)?)?;
                            self.emit(Instruction::ReadAggregateIndex {
                                dst,
                                base: *base,
                                index,
                            });
                            values.push(dst);
                        }
                        inputs.push((member.clone(), values));
                    }
                    self.combine_protocol(protocol, &inputs, None, depth)
                }
                TyKind::Enum(nominal) => {
                    let contract = self
                        .planner
                        .catalog
                        .enumeration(&nominal.declaration)
                        .ok_or(MirLoweringError::MissingBinding("enum protocol contract"))?;
                    let substitution = contract
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(nominal.arguments.iter().cloned())
                        .collect();
                    let variants = contract
                        .variants
                        .iter()
                        .map(|variant| {
                            (
                                variant.slot,
                                variant.name.as_str(),
                                variant
                                    .payload
                                    .iter()
                                    .map(|ty| ty.substitute(&substitution))
                                    .collect(),
                            )
                        })
                        .collect::<Vec<_>>();
                    let prefix = match protocol {
                        Protocol::Hash => {
                            Some(self.enum_hash_prefix(&self.planner.encode_nominal(nominal))?)
                        }
                        Protocol::Debug => Some(
                            nominal
                                .declaration
                                .name()
                                .ok_or(MirLoweringError::MissingBinding("enum protocol name"))?
                                .to_owned(),
                        ),
                        _ => None,
                    };
                    self.enum_protocol(protocol, ty, args, &variants, prefix.as_deref(), depth)
                }
                _ => unreachable!(),
            },
        }
    }

    fn combine_protocol(
        &mut self,
        protocol: Protocol,
        inputs: &[(Ty, Vec<MirValue>)],
        variant: Option<(&str, &str)>,
        depth: usize,
    ) -> Result<MirValue, MirLoweringError> {
        if protocol == Protocol::Debug {
            return self.debug_protocol_parts(inputs, variant, depth);
        }
        if protocol == Protocol::Hash {
            let mut hashes = self.hash_inputs(inputs.len(), variant)?;
            for (ty, args) in inputs {
                hashes.push(self.lower_protocol(protocol, ty, args, depth + 1)?);
            }
            return self.combine_hashes(hashes);
        }
        let dst = self.alloc_builtin(BuiltinType::Bool)?;
        let fail = self.new_block();
        let join = self.new_block();
        for (ty, args) in inputs {
            let cond = self.lower_protocol(protocol, ty, args, depth + 1)?;
            let next = self.new_block();
            self.set_terminator(Terminator::Branch {
                cond,
                then_block: next,
                else_block: fail,
            });
            self.switch_to_block(next);
        }
        let yes = self.lower_constant(Constant::Bool(true), BuiltinType::Bool)?;
        self.jump_with_arguments(join, &[(dst, yes)]);
        self.switch_to_block(fail);
        let no = self.lower_constant(Constant::Bool(false), BuiltinType::Bool)?;
        self.jump_with_arguments(join, &[(dst, no)]);
        self.switch_to_block(join);
        Ok(dst)
    }

    fn enum_protocol(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
        args: &[MirValue],
        variants: &[(usize, &str, Vec<Ty>)],
        prefix: Option<&str>,
        depth: usize,
    ) -> Result<MirValue, MirLoweringError> {
        let dst = self.alloc_builtin(protocol_result(protocol))?;
        let join = self.new_block();
        let fail = self.new_block();
        for (variant, name, members) in variants {
            // A variant with a Never payload cannot be constructed or projected.
            if members.iter().any(impossible_product) {
                continue;
            }
            let matched = self.new_block();
            let next = self.new_block();
            let cond = self.test_enum_variant(ty, args[0], *variant)?;
            self.set_terminator(Terminator::Branch {
                cond,
                then_block: matched,
                else_block: next,
            });
            self.switch_to_block(matched);
            if protocol == Protocol::PartialEq {
                let cond = self.test_enum_variant(ty, args[1], *variant)?;
                let payload = self.new_block();
                self.set_terminator(Terminator::Branch {
                    cond,
                    then_block: payload,
                    else_block: fail,
                });
                self.switch_to_block(payload);
            }
            let mut inputs = Vec::new();
            for (index, member) in members.iter().enumerate() {
                let values = args
                    .iter()
                    .map(|arg| {
                        self.read_enum_field(ty, *arg, *variant, index)?
                            .required("inhabited protocol payload")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                inputs.push((member.clone(), values));
            }
            let result =
                self.combine_protocol(protocol, &inputs, prefix.map(|key| (key, *name)), depth)?;
            self.jump_with_arguments(join, &[(dst, result)]);
            self.switch_to_block(next);
        }
        self.set_terminator(Terminator::Jump(fail));
        self.switch_to_block(fail);
        let zero = match protocol {
            Protocol::PartialEq => self.lower_constant(Constant::Bool(false), BuiltinType::Bool)?,
            Protocol::Debug => {
                self.lower_constant(Constant::Str(String::new()), BuiltinType::String)?
            }
            _ => self.lower_constant(Constant::I64(0), BuiltinType::I64)?,
        };
        self.jump_with_arguments(join, &[(dst, zero)]);
        self.switch_to_block(join);
        Ok(dst)
    }

    fn debug_protocol_parts(
        &mut self,
        inputs: &[(Ty, Vec<MirValue>)],
        variant: Option<(&str, &str)>,
        depth: usize,
    ) -> Result<MirValue, MirLoweringError> {
        if let Some((enum_name, variant_name)) = variant
            && inputs.is_empty()
        {
            return self.lower_constant(
                Constant::Str(format!("{enum_name}::{variant_name}")),
                BuiltinType::String,
            );
        }
        let count = inputs
            .len()
            .checked_mul(2)
            .and_then(|n| n.checked_add(1))
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        let mut parts = ValueBuffer::new();
        parts
            .try_reserve_exact(count)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        let mut literal = match variant {
            Some((enum_name, variant_name)) => format!("{enum_name}::{variant_name}("),
            None => "(".into(),
        };
        for (ty, args) in inputs {
            let text = self.lower_protocol(Protocol::Debug, ty, args, depth + 1)?;
            if !parts.is_empty() {
                literal.push_str(", ");
            }
            parts.push(
                self.lower_constant(Constant::Str(mem::take(&mut literal)), BuiltinType::String)?,
            );
            parts.push(text);
        }
        let closing = if variant.is_none() && inputs.len() == 1 {
            ",)"
        } else {
            ")"
        };
        parts.push(self.lower_constant(Constant::Str(closing.into()), BuiltinType::String)?);
        self.join_string_parts(parts)
    }

    pub(in crate::source::lower) fn hash_inputs(
        &mut self,
        count: usize,
        variant: Option<(&str, &str)>,
    ) -> Result<ValueBuffer, MirLoweringError> {
        let mut hashes = ValueBuffer::new();
        if let Some((prefix, variant)) = variant {
            let tag = Constant::Str(format!("{prefix}:{variant}"));
            hashes.push(self.lower_constant(tag, BuiltinType::String)?);
        }
        hashes
            .try_reserve_exact(count)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        Ok(hashes)
    }

    /// A flat tuple consumes one wire type node for its root and one per input
    /// (a symbolic string tag or an i64 hash). Fold wide sequences only after
    /// all member callbacks have run, carrying the prefix into each next tuple.
    pub(in crate::source::lower) fn combine_hashes(
        &mut self,
        hashes: ValueBuffer,
    ) -> Result<MirValue, MirLoweringError> {
        const WIDTH: usize = MAX_TYPE_NODES - 1;
        if hashes.len() <= WIDTH {
            return self.hash_tuple(hashes);
        }
        let mut remaining = hashes.as_slice();
        let mut prefix = None;
        loop {
            self.planner.check()?;
            let count = usize::from(prefix.is_some());
            let (chunk, tail) = remaining.split_at(remaining.len().min(WIDTH - count));
            let mut parts = ValueBuffer::new();
            parts
                .try_reserve_exact(count + chunk.len())
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            parts.extend(prefix);
            parts.extend_from_slice(chunk);
            let hash = self.hash_tuple(parts)?;
            if tail.is_empty() {
                return Ok(hash);
            }
            prefix = Some(hash);
            remaining = tail;
        }
    }

    fn hash_tuple(&mut self, hashes: ValueBuffer) -> Result<MirValue, MirLoweringError> {
        let tuple = self.make_tuple(hashes)?;
        self.emit_intrinsic(RuntimePrimitive::ValueHash, &[tuple])
    }

    // A variant name is unique in one checked enum. Fingerprint the applied
    // symbolic owner once, independently of slots, then append each name.
    pub(in crate::source::lower) fn enum_hash_prefix(
        &self,
        nominal: &NominalTy,
    ) -> Result<String, MirLoweringError> {
        let cancel = &self.planner.options.cancel;
        let mut references = HashSet::new();
        nominal.visit_definition_ids(
            &mut |id| {
                references.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
        let encoding =
            PortableDefinitionTable::encode(&references).map_err(|error| match error {
                PortableDefinitionError::Cancelled => DefinitionReferenceError::Cancelled,
                PortableDefinitionError::RecordLimit
                | PortableDefinitionError::InvalidIdentity(_) => {
                    DefinitionReferenceError::LimitExceeded
                }
                PortableDefinitionError::InvalidRecord
                | PortableDefinitionError::InvalidReference => {
                    DefinitionReferenceError::InvalidContract
                }
            })?;
        let nominal = NominalTyRecord::encode(nominal, &encoding, cancel)?;
        let mut hash = Hasher::new();
        canonical::write(&mut hash, &(encoding.table, nominal))
            .map_err(|_| DefinitionReferenceError::InvalidContract)?;
        Ok(hash.finalize().to_hex().to_string())
    }
}
