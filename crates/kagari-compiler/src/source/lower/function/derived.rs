//! Emit ordinary method bodies over the declaring type's checked field order.

use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Join, Lowered,
    },
    state::FunctionLowerer,
    support::impossible_product,
};
use kagari_base::{identity::references::DefinitionReferenceError, span::Span};
use kagari_mir::{
    ids::BlockId,
    instruction::{AggregateFieldRef, Constant, Instruction, MirValue, Terminator},
};
use kagari_sema::{
    aggregates::VariantSignature, compile_input::program::DerivedMethod, types::TypeSubstitution,
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

mod debug;
mod hash;

/// Only the current arm's types are specialized ahead of time. Member values
/// stay in the object until immediately before the corresponding callback.
struct DerivedCase<'a> {
    protocol: Protocol,
    hash_prefix: Option<&'a str>,
    owner: &'a NominalTy,
    variant: Option<&'a VariantSignature>,
    members: &'a [AppliedMember<'a>],
}

struct AppliedMember<'a> {
    ty: Ty,
    label: Option<&'a str>,
    span: Span,
}

impl DerivedCase<'_> {
    fn len(&self) -> usize {
        self.members.len()
    }

    fn for_each<const N: usize>(
        &self,
        lowerer: &mut FunctionLowerer<'_, '_>,
        receivers: [MirValue; N],
        mut visit: impl FnMut(
            &mut FunctionLowerer<'_, '_>,
            &Ty,
            Option<&str>,
            [MirValue; N],
        ) -> Result<(), MirLoweringError>,
    ) -> Lowered<()> {
        let variant = self.variant.map(|v| v.slot);
        for (slot, member) in self.members.iter().enumerate() {
            lowerer.planner.check()?;
            if variant.is_none() && impossible_product(&member.ty) {
                return Ok(lowerer.with_debug_span(member.span, |this| this.diverge()));
            }
            lowerer.with_debug_span(member.span, |this| {
                let semantic = this.planner.encode_type(&member.ty);
                let mut values = receivers;
                for base in &mut values {
                    let dst = this.alloc_temp(semantic.clone())?;
                    this.emit(match variant {
                        Some(variant) => Instruction::ReadEnumPayload {
                            dst,
                            value: *base,
                            enumeration: self.owner.clone(),
                            variant,
                            index: slot,
                        },
                        None => Instruction::ReadAggregateField {
                            dst,
                            base: *base,
                            field: AggregateFieldRef {
                                owner: self.owner.clone(),
                                slot,
                            },
                        },
                    });
                    *base = dst;
                }
                visit(this, &member.ty, member.label, values)
            })?;
        }
        Ok(Normal(()))
    }
}

impl FunctionLowerer<'_, '_> {
    pub(super) fn derived_body(
        &mut self,
        method: &DerivedMethod<'_>,
        receiver: &Ty,
        args: &[MirValue],
    ) -> Lowered {
        let mut join = Join::Unreached;
        let mut failure = None;
        self.planner
            .record_concrete_layout(receiver.clone(), method.request.site);
        match receiver.kind() {
            TyKind::Struct(nominal) | TyKind::ValueStruct(nominal) => {
                let contract = self
                    .catalog
                    .structure(&nominal.declaration)
                    .ok_or(MirLoweringError::MissingBinding("derived struct"))?;
                let substitution = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(nominal.arguments.iter().cloned())
                    .collect();
                let members = self.derived_members(
                    method,
                    &substitution,
                    None,
                    contract
                        .fields
                        .iter()
                        .map(|field| (&field.ty, Some(field.name.as_str()))),
                )?;
                let case = DerivedCase {
                    protocol: method.request.protocol,
                    hash_prefix: None,
                    owner: nominal,
                    variant: None,
                    members: &members,
                };
                let result = self.derived_case(&case, args, &mut failure)?;
                if failure.is_none() {
                    return Ok(result);
                }
                self.join_arm(&mut join, &Demand::Value, result.map(Some))?;
            }
            TyKind::Enum(nominal) => {
                let contract = self
                    .catalog
                    .enumeration(&nominal.declaration)
                    .ok_or(MirLoweringError::MissingBinding("derived enum"))?;
                let substitution = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(nominal.arguments.iter().cloned())
                    .collect();
                let prefix = (method.request.protocol == Protocol::Hash)
                    .then(|| self.enum_hash_prefix(nominal))
                    .transpose()?;
                for variant in &contract.variants {
                    self.planner.check()?;
                    let labels = variant.shape.labels();
                    let members =
                        self.derived_members(
                            method,
                            &substitution,
                            Some(variant.slot),
                            variant.payload.iter().enumerate().map(|(index, ty)| {
                                (ty, labels.map(|labels| labels[index].as_str()))
                            }),
                        )?;
                    if members.iter().any(|member| impossible_product(&member.ty)) {
                        continue;
                    }
                    let case = DerivedCase {
                        protocol: method.request.protocol,
                        hash_prefix: prefix.as_deref(),
                        owner: nominal,
                        variant: Some(variant),
                        members: &members,
                    };
                    let next = self.new_block();
                    self.with_debug_span(method.variant_span(variant.slot), |this| {
                        this.derived_variant(nominal, variant.slot, args[0], next)?;
                        if method.request.protocol == Protocol::PartialEq {
                            let fail = *failure.get_or_insert_with(|| this.new_block());
                            this.derived_variant(nominal, variant.slot, args[1], fail)?;
                        }
                        Ok::<_, MirLoweringError>(())
                    })?;
                    let result = self.derived_case(&case, args, &mut failure)?;
                    self.join_arm(&mut join, &Demand::Value, result.map(Some))?;
                    self.switch_to_block(next);
                }
                // No tag outside the inhabited arms can occur, including an empty enum.
                self.set_terminator(Terminator::Unreachable);
            }
            _ => return Err(MirLoweringError::MissingBinding("derived receiver")),
        }
        if let Some(failure) = failure {
            self.switch_to_block(failure);
            let no = self.lower_constant(Constant::Bool(false), BuiltinType::Bool)?;
            self.join_arm(&mut join, &Demand::Value, Normal(Some(no)))?;
        }
        self.finish_join(join).value()
    }

    fn derived_members<'m>(
        &self,
        method: &DerivedMethod<'_>,
        substitution: &TypeSubstitution,
        variant: Option<usize>,
        members: impl ExactSizeIterator<Item = (&'m Ty, Option<&'m str>)>,
    ) -> Result<Vec<AppliedMember<'m>>, MirLoweringError> {
        let mut applied = Vec::new();
        applied
            .try_reserve_exact(members.len())
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        for (slot, (ty, label)) in members.enumerate() {
            // Each member is a separate type application, even for very wide declarations.
            let span = method.member_span(variant, slot);
            let ty = self.planner.argument(ty, substitution, span)?;
            applied.push(AppliedMember { ty, label, span });
        }
        Ok(applied)
    }

    fn derived_variant(
        &mut self,
        owner: &NominalTy,
        variant: usize,
        value: MirValue,
        mismatch: BlockId,
    ) -> Result<(), MirLoweringError> {
        let cond = self.alloc_builtin(BuiltinType::Bool)?;
        self.emit(Instruction::TestEnumVariant {
            dst: cond,
            value,
            enumeration: owner.clone(),
            variant,
        });
        self.derived_branch(cond, mismatch);
        Ok(())
    }

    fn derived_branch(&mut self, cond: MirValue, mismatch: BlockId) {
        let next = self.new_block();
        self.set_terminator(Terminator::Branch {
            cond,
            then_block: next,
            else_block: mismatch,
        });
        self.switch_to_block(next);
    }

    fn derived_case(
        &mut self,
        case: &DerivedCase<'_>,
        args: &[MirValue],
        failure: &mut Option<BlockId>,
    ) -> Lowered {
        match (case.protocol, args) {
            (Protocol::PartialEq, &[left, right]) => {
                let Normal(()) = case.for_each(self, [left, right], |this, ty, _, values| {
                    let equal = this.lower_protocol(Protocol::PartialEq, ty, &values, 0)?;
                    let fail = *failure.get_or_insert_with(|| this.new_block());
                    this.derived_branch(equal, fail);
                    Ok(())
                })?
                else {
                    return Ok(Diverged);
                };
                Ok(Normal(
                    self.lower_constant(Constant::Bool(true), BuiltinType::Bool)?,
                ))
            }
            (Protocol::Hash, &[receiver]) => self.derived_hash(case, receiver),
            (Protocol::Debug, &[receiver]) => self.derived_debug(case, receiver),
            _ => Err(MirLoweringError::MissingBinding("checked derived callable")),
        }
    }
}
