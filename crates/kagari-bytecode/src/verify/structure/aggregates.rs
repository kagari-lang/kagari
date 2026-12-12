//! Exact aggregate carrier, declared access and construction checks.

use super::{Checker, Layout};
use crate::{
    program::{SlotBank, SlotType},
    verify::{
        Budget, VerifyError,
        flow::{Effect, Window},
        require,
    },
    word::{AggregateMember, Opcode},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::layout::StructFieldLayout;
use kagari_types::{
    language::binding::result_declaration,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

impl Checker<'_, '_> {
    pub(super) fn construct(
        &mut self,
        opcode: Opcode,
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
                .ok_or(VerifyError::InvalidProduct("enum layout index"))?;
            self.require_nominal_access(&enumeration.declaration)?;
            let member = enumeration
                .variants
                .get(variant as usize)
                .ok_or(VerifyError::InvalidProduct("enum variant index"))?;
            let capture = opcode == Opcode::MakeResultErr;
            require(
                member.reports_failure == capture
                    && (!capture
                        || variant == 1 && enumeration.declaration == result_declaration()),
                "Result Err constructor requires canonical reporting variant and explicit origin capture",
            )?;
            (
                self.layout
                    .aggregate(dst, &enumeration.declaration, &enumeration.arguments)?,
                self.window_inputs(member.payload.iter(), bases, budget)?,
            )
        } else {
            let structure = module
                .structures
                .get(index as usize)
                .ok_or(VerifyError::InvalidProduct("struct layout index"))?;
            self.require_nominal_access(&structure.declaration)?;
            budget.work(structure.fields.len())?;

            require(
                structure.fields.iter().all(|field| {
                    field
                        .visibility
                        .allows(structure.declaration.module(), self.accessor.module())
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
            .ok_or(VerifyError::InvalidProduct("tuple field index"))?;
        require(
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
                    .ok_or(VerifyError::InvalidProduct("enum layout index"))?;
                self.require_nominal_access(&enumeration.declaration)?;
                let variant = |index: u32| {
                    enumeration
                        .variants
                        .get(index as usize)
                        .ok_or(VerifyError::InvalidProduct("enum variant index"))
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
                        .ok_or(VerifyError::InvalidProduct("enum payload index"))?
                        .clone(),
                    AggregateMember::Field(_) => {
                        return Err(VerifyError::InvalidProduct("enum member kind"));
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
        require(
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
            .ok_or(VerifyError::InvalidProduct("struct layout index"))?;
        self.require_nominal_access(&structure.declaration)?;
        let field = structure
            .fields
            .get(field as usize)
            .ok_or(VerifyError::InvalidProduct("struct field index"))?;
        require(
            field
                .visibility
                .allows(structure.declaration.module(), self.accessor.module()),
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

    fn require_nominal_access(&self, declaration: &DefinitionId) -> Result<(), VerifyError> {
        require(
            Visibility::Private.allows(declaration.module(), self.accessor.module())
                || self
                    .product
                    .graph()
                    .public_type(declaration, self.owner)
                    .is_some(),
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
        require(member.mutable, "write to immutable struct field")?;
        let bank = if opcode == Opcode::SetStructFieldRef {
            SlotBank::Ref
        } else {
            SlotBank::Scalar
        };
        require(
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
        Err(VerifyError::InvalidProduct("exact tuple value required"))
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
        require(matches, "aggregate operand exact layout type")?;
        Ok(local)
    }
}
