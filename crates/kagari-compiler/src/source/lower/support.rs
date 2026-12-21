use crate::source::{
    elaborate::model::{CheckedLocal, ValueBinding},
    lower::{MirLoweringError, state::FunctionLowerer},
    types,
};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::{
    numeric_exec::NumericOperation,
    operations::{BinaryOp, UnaryOp},
};
use kagari_hir::hir::{
    expr::ops::{BinaryOp as HirBinaryOp, PrefixOp},
    ids::{ExprId, PlaceId},
};
use kagari_mir::{
    function::MirCarrier,
    ids::{LocalId, ModuleSlotId},
    instruction::{AggregateFieldRef, Constant, Instruction, MirValue, ValueBuffer},
};
use kagari_sema::{compile_input::body::bindings::BindingId, typeck::scalar::ScalarValue};
use kagari_types::{
    integer::IntegerOp,
    language::Protocol,
    scalar::{BuiltinType, IntegerType},
    ty::{NominalTy, Ty, TyKind},
};
use std::slice;

// A tuple requires a value for every element. A type argument alone
// says nothing about inhabitation, e.g. Option<!> still has None.
pub(super) fn impossible_product(ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Tuple(elements) => elements.iter().any(impossible_product),
        _ => ty.is_never(),
    }
}

pub(crate) fn lower_scalar(value: ScalarValue) -> Constant {
    match value {
        ScalarValue::Unit => Constant::Unit,
        ScalarValue::Bool(value) => Constant::Bool(value),
        ScalarValue::Integer { value, ty } => match ty {
            IntegerType::I8 | IntegerType::I16 | IntegerType::I32 => Constant::I32(value as i32),
            IntegerType::U64 => Constant::U64(value as u64),
            IntegerType::I64 | IntegerType::U8 | IntegerType::U16 | IntegerType::U32 => {
                Constant::I64(value as i64)
            }
        },
        ScalarValue::F32(value) => Constant::F32(value),
        ScalarValue::F64(value) => Constant::F64(value),
        ScalarValue::String(value) => Constant::Str(value),
        ScalarValue::Char(value) => Constant::Char(value),
    }
}

impl FunctionLowerer<'_, '_> {
    /// Protocol lowering must use the checked declaration supplied by HIR. A
    /// missing contract or slot is an invalid lowering input, not a catalog fallback.
    pub(super) fn protocol_method(
        &self,
        protocol: Protocol,
        slot: usize,
    ) -> Result<DefinitionId, MirLoweringError> {
        self.planner
            .catalog
            .trait_(&protocol.definition())
            .and_then(|contract| contract.methods.get(slot))
            .map(|method| method.id.clone())
            .ok_or(MirLoweringError::MissingBinding("checked protocol method"))
    }

    pub(crate) fn bind_local(
        &mut self,
        binding: &CheckedLocal,
    ) -> Result<LocalId, MirLoweringError> {
        let carrier = self
            .cell_locals
            .contains(&binding.id)
            .then_some(MirCarrier::Cell);
        let semantic = self.semantic_type(&binding.ty)?;
        let local = self.alloc_local(binding.name.clone(), semantic, binding.span, carrier);
        self.locals.insert(binding.id, local);
        Ok(local)
    }

    pub(crate) fn lookup_binding(&self, binding: BindingId) -> Result<LocalId, MirLoweringError> {
        match binding {
            BindingId::Parameter(id) => self
                .params
                .get(&id)
                .copied()
                .ok_or(MirLoweringError::MissingBinding("parameter")),
            BindingId::Local(id) => self
                .locals
                .get(&id)
                .copied()
                .ok_or(MirLoweringError::MissingBinding("local")),
        }
    }

    /// Authored value type before any explicit conversion operation.
    pub(crate) fn expression_type(&self, id: ExprId) -> Option<Ty> {
        self.source_body().value(id).map(|value| value.ty.clone())
    }

    pub(crate) fn expression_span(&self, id: ExprId) -> Span {
        self.source_body()
            .value(id)
            .expect("expanded expression")
            .span
    }

    pub(crate) fn array_element_type(&self, expr_id: ExprId) -> Result<Ty, MirLoweringError> {
        let ty = self
            .expression_type(expr_id)
            .ok_or(MirLoweringError::MissingExprType(expr_id))?;
        let TyKind::Array(item) = ty.kind() else {
            return Err(MirLoweringError::MissingBinding(
                "checked array literal element type",
            ));
        };
        self.semantic_type(item)
    }

    pub(crate) fn expr_semantic_type(&self, expr_id: ExprId) -> Result<Ty, MirLoweringError> {
        let ty = self
            .expression_type(expr_id)
            .ok_or(MirLoweringError::MissingExprType(expr_id))?;
        self.semantic_type(&ty)
    }

    pub(crate) fn place_semantic_type(&self, place_id: PlaceId) -> Result<Ty, MirLoweringError> {
        let place = self
            .source_body()
            .places
            .get(&place_id)
            .ok_or(MirLoweringError::UnresolvedPlace(place_id))?;
        self.semantic_type(&place.ty)
    }

    pub(crate) fn aggregate_field_ref(
        &self,
        field: &DefinitionId,
        receiver: &Ty,
    ) -> Result<AggregateFieldRef, MirLoweringError> {
        let field = self.catalog.field(field).expect("checked field contract");
        if self.catalog.native_type(&field.owner).is_some() {
            return Err(MirLoweringError::UnsupportedExpr(
                "Native type field access requires runtime field adapters",
            ));
        }

        let owner = self.nominal_instance(receiver)?;
        if owner.declaration != field.owner {
            return Err(MirLoweringError::MissingBinding("field instance owner"));
        }
        Ok(AggregateFieldRef {
            owner,
            slot: field.slot,
        })
    }

    pub(crate) fn nominal_instance(&self, ty: &Ty) -> Result<NominalTy, MirLoweringError> {
        let types = self.planner.arguments(
            slice::from_ref(ty),
            &self.instance.substitution,
            self.function.debug.source_span,
        )?;
        let ty = &types[0];
        if !ty.is_concrete() {
            return Err(MirLoweringError::MissingBinding(
                "concrete nominal instance",
            ));
        }
        let (TyKind::NativeObject(ty) | TyKind::Struct(ty) | TyKind::Enum(ty) | TyKind::Trait(ty)) =
            ty.kind()
        else {
            return Err(MirLoweringError::MissingBinding("nominal instance"));
        };
        Ok(self.planner.encode_nominal(ty))
    }

    pub(crate) fn expr_nominal_instance(&self, id: ExprId) -> Result<NominalTy, MirLoweringError> {
        let ty = self
            .expression_type(id)
            .ok_or(MirLoweringError::MissingExprType(id))?;
        self.nominal_instance(&ty)
    }

    pub(crate) fn lower_constant(&mut self, constant: Constant, ty: BuiltinType) -> MirValue {
        self.lower_typed_constant(constant, Ty::builtin(ty))
    }

    pub(crate) fn lower_typed_constant(&mut self, constant: Constant, ty: Ty) -> MirValue {
        let dst = self.alloc_temp(ty);
        self.emit(Instruction::LoadConst { dst, constant });
        dst
    }

    pub(crate) fn lower_unit(&mut self) -> MirValue {
        self.lower_constant(Constant::Unit, BuiltinType::Unit)
    }

    pub(crate) fn register_type(&self, value: MirValue) -> Result<&Ty, MirLoweringError> {
        self.function
            .semantic
            .registers
            .get(&value.temp.index())
            .ok_or(MirLoweringError::MissingBinding(
                "MIR register payload type",
            ))
    }

    pub(crate) fn local_type(&self, local: LocalId) -> Result<&Ty, MirLoweringError> {
        self.function
            .semantic
            .locals
            .get(&local.index())
            .ok_or(MirLoweringError::MissingBinding("MIR local payload type"))
    }

    /// Copy a local home as-is, including an internal carrier if present.
    pub(crate) fn load_local(&mut self, local: LocalId) -> Result<MirValue, MirLoweringError> {
        let ty = self.local_type(local)?.clone();
        let carrier = self.function.carriers.locals.get(&local.index()).copied();
        let dst = self.alloc_carried_temp(ty, carrier);
        self.emit(Instruction::LoadLocal { dst, local });
        Ok(dst)
    }

    pub(crate) fn read_local(&mut self, local: LocalId) -> Result<MirValue, MirLoweringError> {
        let value = self.load_local(local)?;
        if self.function.carriers.locals.get(&local.index()) == Some(&MirCarrier::Cell) {
            self.read_cell(value)
        } else {
            Ok(value)
        }
    }

    pub(crate) fn read_cell(&mut self, cell: MirValue) -> Result<MirValue, MirLoweringError> {
        let dst = self.alloc_temp(self.register_type(cell)?.clone());
        self.emit(Instruction::ReadCell { dst, cell });
        Ok(dst)
    }

    pub(crate) fn pack_arguments(
        &mut self,
        elements: ValueBuffer,
    ) -> Result<MirValue, MirLoweringError> {
        if elements.is_empty() {
            return Ok(self.lower_unit());
        }
        self.make_tuple(elements)
    }

    /// Pack the exact operand types, not their shared physical representations.
    pub(crate) fn make_tuple(
        &mut self,
        elements: ValueBuffer,
    ) -> Result<MirValue, MirLoweringError> {
        let ty = Ty::tuple(
            elements
                .iter()
                .map(|&value| self.register_type(value).cloned())
                .collect::<Result<_, _>>()?,
        );
        let dst = self.alloc_temp(ty);
        self.emit(Instruction::MakeTuple { dst, elements });
        Ok(dst)
    }

    pub(super) fn load_static(&mut self, slot: ModuleSlotId) -> MirValue {
        let ty = self.planner.static_slots[slot.index()].contract.ty.clone();
        let dst = self.alloc_temp(ty);
        self.emit(Instruction::LoadModule { dst, slot });
        dst
    }

    pub(crate) fn lower_binding(
        &mut self,
        binding: ValueBinding,
    ) -> Result<MirValue, MirLoweringError> {
        let binding = match binding {
            ValueBinding::Static(declaration) => {
                let slot = self.planner.static_slot(declaration)?;
                return Ok(self.load_static(slot));
            }
            ValueBinding::Lexical(binding) => binding,
        };
        let local = self.lookup_binding(binding)?;
        self.read_local(local)
    }

    pub(super) fn emit_primitive_unary(
        &mut self,
        op: PrefixOp,
        operand: MirValue,
        result: Ty,
    ) -> Result<MirValue, MirLoweringError> {
        let dst = self.alloc_temp(result);
        let instruction = match (op, self.register_type(operand)?.kind()) {
            (PrefixOp::Not, TyKind::Builtin(input)) if input.integer_layout().is_some() => {
                Instruction::Numeric {
                    dst,
                    operation: NumericOperation {
                        op: IntegerOp::BitNot,
                        input: *input,
                        rhs: None,
                    },
                    lhs: operand,
                    rhs: None,
                }
            }
            _ => Instruction::Unary {
                dst,
                op: match op {
                    PrefixOp::Neg => UnaryOp::Neg,
                    PrefixOp::Not => UnaryOp::Not,
                },
                operand,
            },
        };
        self.emit(instruction);
        Ok(dst)
    }

    pub(super) fn emit_primitive_binary(
        &mut self,
        op: HirBinaryOp,
        lhs: MirValue,
        rhs: MirValue,
        result: Ty,
    ) -> Result<MirValue, MirLoweringError> {
        // Expressions and compound writes use the same semantic operand types.
        // A shift count may have a different width and sign from the input.
        let op = if let (TyKind::Builtin(left), TyKind::Builtin(right)) = (
            self.register_type(lhs)?.kind(),
            self.register_type(rhs)?.kind(),
        ) && let Some(operation) = types::lower_numeric_operation(op, *left, *right)
        {
            BinaryOp::Numeric(operation)
        } else {
            match op {
                HirBinaryOp::Add => BinaryOp::Add,
                HirBinaryOp::Sub => BinaryOp::Sub,
                HirBinaryOp::Mul => BinaryOp::Mul,
                HirBinaryOp::Div => BinaryOp::Div,
                HirBinaryOp::Rem => BinaryOp::Rem,
                HirBinaryOp::BitAnd
                | HirBinaryOp::BitOr
                | HirBinaryOp::BitXor
                | HirBinaryOp::Shl
                | HirBinaryOp::Shr => {
                    return Err(MirLoweringError::MissingBinding("integer binary operands"));
                }
                HirBinaryOp::Eq => BinaryOp::Eq,
                HirBinaryOp::NotEq => BinaryOp::NotEq,
                HirBinaryOp::IdentityEq => BinaryOp::IdentityEq,
                HirBinaryOp::IdentityNotEq => BinaryOp::IdentityNotEq,
                HirBinaryOp::Lt => BinaryOp::Lt,
                HirBinaryOp::Gt => BinaryOp::Gt,
                HirBinaryOp::Le => BinaryOp::Le,
                HirBinaryOp::Ge => BinaryOp::Ge,
                HirBinaryOp::AndAnd => BinaryOp::AndAnd,
                HirBinaryOp::OrOr => BinaryOp::OrOr,
            }
        };
        let dst = self.alloc_temp(result);
        self.emit(Instruction::Binary { dst, op, lhs, rhs });
        Ok(dst)
    }
}
