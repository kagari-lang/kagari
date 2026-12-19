//! Exact aggregate carrier, declared access and construction checks.

use super::{Checker, Layout};
use crate::{
    program::contract::nominal,
    verify::{
        Budget, Rule, VerifyError,
        flow::{Effect, Window},
    },
    word::{AggregateMember, Opcode},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    layout::StructFieldLayout,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl Checker<'_, '_> {
    pub(super) fn construct(
        &mut self,
        dst: u32,
        index: u32,
        variant: Option<u32>,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let module = self.product.module(self.owner);
        let (local, inputs) = if let Some(variant) = variant {
            let enumeration = module
                .enumerations
                .get(index as usize)
                .ok_or(Rule::Word.invalid("enum layout index"))?;
            self.require_nominal_access(&enumeration.application())?;
            let member = enumeration
                .variants
                .get(variant as usize)
                .ok_or(Rule::Word.invalid("enum variant index"))?;
            (
                self.layout
                    .aggregate(dst, &enumeration.declaration, &enumeration.arguments)?,
                self.window_inputs(member.payload.iter(), bases, budget)?,
            )
        } else {
            let structure = module
                .structures
                .get(index as usize)
                .ok_or(Rule::Word.invalid("struct layout index"))?;
            self.require_nominal_access(&Ty::structure(nominal(
                &structure.declaration,
                &structure.arguments,
            )))?;
            budget.work(structure.fields.len())?;

            Rule::Link.require(
                structure.fields.iter().all(|field| {
                    self.product.graph().access(
                        self.owner,
                        structure.declaration.module(),
                        field.visibility,
                    )
                }),
                "struct field construction access",
            )?;
            (
                self.layout
                    .aggregate(dst, &structure.declaration, &structure.arguments)?,
                self.window_inputs(
                    structure.fields.iter().map(|field| &field.ty),
                    bases,
                    budget,
                )?,
            )
        };
        Ok(Effect {
            write: Some(local),
            window: Window::Consume {
                inputs,
                mismatch: "uninitialized or mistyped aggregate input",
            },
            ..Effect::default()
        })
    }

    pub(super) fn make_tuple(
        &mut self,
        dst: u32,
        bases: [u32; 2],
        budget: &mut Budget<'_>,
    ) -> Result<Effect, VerifyError> {
        let (local, fields) = self.layout.tuple(dst)?;
        Ok(Effect {
            write: Some(local),
            window: Window::Consume {
                inputs: self.window_inputs(fields.iter(), bases, budget)?,
                mismatch: "uninitialized or mistyped tuple field",
            },
            ..Effect::default()
        })
    }

    pub(super) fn tuple_read(
        &self,
        bank: SlotBank,
        receiver: u32,
        dst: u32,
        field: u32,
    ) -> Result<Effect, VerifyError> {
        let (source, fields) = self.layout.tuple(receiver)?;
        let ty = fields
            .get(field as usize)
            .ok_or(Rule::Word.invalid("tuple field index"))?;
        Rule::Word.require(
            !ty.is_never() && SlotBank::for_value(ty) == bank,
            "tuple field result bank or uninhabited type",
        )?;
        Ok(Effect {
            reads: [Some(source), None, None],
            write: Some(self.layout.value(bank, dst, ty)?),
            ..Effect::default()
        })
    }

    pub(super) fn aggregate_read(
        &self,
        opcode: Opcode,
        receiver: u32,
        dst: u32,
        index: u32,
        member: AggregateMember,
    ) -> Result<Effect, VerifyError> {
        let module = self.product.module(self.owner);
        let layout = self.layout;
        let (source, ty) = match member {
            AggregateMember::Field(field) => {
                let (receiver, field) = self.struct_member(receiver, index, field, false)?;
                (receiver, field.ty.clone())
            }
            _ => {
                let enumeration = module
                    .enumerations
                    .get(index as usize)
                    .ok_or(Rule::Word.invalid("enum layout index"))?;
                self.require_nominal_access(&enumeration.application())?;
                let variant = |index: u32| {
                    enumeration
                        .variants
                        .get(index as usize)
                        .ok_or(Rule::Word.invalid("enum variant index"))
                };
                let ty = match member {
                    AggregateMember::Tag => Ty::builtin(BuiltinType::U32),
                    AggregateMember::Variant(index) => {
                        variant(index)?;
                        Ty::builtin(BuiltinType::Bool)
                    }
                    AggregateMember::Payload {
                        variant: index,
                        field,
                    } => variant(index)?
                        .payload
                        .get(field as usize)
                        .ok_or(Rule::Word.invalid("enum payload index"))?
                        .clone(),
                    AggregateMember::Field(_) => {
                        return Err(Rule::Word.invalid("enum member kind"));
                    }
                };
                (
                    layout.aggregate(receiver, &enumeration.declaration, &enumeration.arguments)?,
                    ty,
                )
            }
        };
        let bank = if matches!(
            opcode,
            Opcode::GetStructFieldRef | Opcode::GetEnumPayloadRef
        ) {
            SlotBank::Ref
        } else {
            SlotBank::Scalar
        };
        Rule::Word.require(
            !ty.is_never() && SlotBank::for_value(&ty) == bank,
            "aggregate read result bank or uninhabited type",
        )?;
        Ok(Effect {
            reads: [Some(source), None, None],
            write: Some(layout.value(bank, dst, &ty)?),
            ..Effect::default()
        })
    }

    fn struct_member(
        &self,
        receiver: u32,
        index: u32,
        field: u32,
        write: bool,
    ) -> Result<(u32, &StructFieldLayout), VerifyError> {
        let module = self.product.module(self.owner);
        let structure = module
            .structures
            .get(index as usize)
            .ok_or(Rule::Word.invalid("struct layout index"))?;
        self.require_nominal_access(&Ty::structure(nominal(
            &structure.declaration,
            &structure.arguments,
        )))?;
        let field = structure
            .fields
            .get(field as usize)
            .ok_or(Rule::Word.invalid("struct field index"))?;
        Rule::Link.require(
            self.product.graph().access(
                self.owner,
                structure.declaration.module(),
                field.visibility,
            ),
            if write {
                "struct field write access"
            } else {
                "struct field read access"
            },
        )?;
        let local =
            self.layout
                .aggregate(receiver, &structure.declaration, &structure.arguments)?;
        Ok((local, field))
    }

    fn require_nominal_access(&self, ty: &Ty) -> Result<(), VerifyError> {
        Rule::Link.require(
            self.product.graph().layout_access(ty, self.owner),
            "private aggregate access",
        )
    }

    pub(super) fn struct_field_write(
        &self,
        opcode: Opcode,
        receiver: u32,
        src: u32,
        index: u32,
        field: u32,
    ) -> Result<Effect, VerifyError> {
        let (receiver, member) = self.struct_member(receiver, index, field, true)?;
        Rule::Link.require(member.mutable, "write to immutable struct field")?;
        let bank = if opcode == Opcode::SetStructFieldRef {
            SlotBank::Ref
        } else {
            SlotBank::Scalar
        };
        Rule::Word.require(
            !member.ty.is_never() && SlotBank::for_value(&member.ty) == bank,
            "struct field write source bank or uninhabited type",
        )?;
        Ok(Effect {
            reads: [
                Some(receiver),
                Some(self.layout.value(bank, src, &member.ty)?),
                None,
            ],
            ..Effect::default()
        })
    }
}

impl<'a> Layout<'a> {
    fn tuple(self, register: u32) -> Result<(u32, &'a [Ty]), VerifyError> {
        let (local, slot) = self.local(SlotBank::Ref, register)?;
        if let SlotType::Value(ty) = slot
            && let TyKind::Tuple(fields) = ty.kind()
        {
            return Ok((local, fields));
        }
        Err(Rule::Word.invalid("exact tuple value required"))
    }

    fn aggregate(
        self,
        register: u32,
        declaration: &DefinitionId,
        arguments: &[Ty],
    ) -> Result<u32, VerifyError> {
        let (local, slot) = self.local(SlotBank::Ref, register)?;
        let matches = if let SlotType::Value(ty) = slot {
            match (ty.kind(), declaration.kind()) {
                (TyKind::Struct(nominal), Some(DefinitionKind::Struct))
                | (TyKind::Enum(nominal), Some(DefinitionKind::Enum)) => {
                    &nominal.declaration == declaration
                        && nominal.arguments == arguments
                        && nominal.associated_types.is_empty()
                }
                _ => false,
            }
        } else {
            false
        };
        Rule::Word.require(matches, "aggregate operand exact layout type")?;
        Ok(local)
    }
}
