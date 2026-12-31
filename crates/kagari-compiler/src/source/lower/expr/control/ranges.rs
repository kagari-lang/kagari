//! Integer traversal uses a scalar block parameter independent of the pattern home.
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Lowered,
    },
    state::{FunctionLowerer, LoopExit, LoopScope},
    support::lower_scalar,
};
use kagari_hir::hir::{
    expr::ops::BinaryOp,
    ids::{BlockId, PatternId},
};
use kagari_mir::instruction::{MirValue, Terminator};
use kagari_sema::typeck::scalar::ScalarValue;
use kagari_types::{
    language::binding,
    scalar::{BuiltinType, IntegerType},
    ty::{NominalTy, Ty, TyKind},
};

pub(super) struct IntegerRange<'a> {
    owner: &'a NominalTy,
    pub(super) item: &'a Ty,
    width: IntegerType,
    inclusive: bool,
}

impl<'a> IntegerRange<'a> {
    pub(super) fn select(concrete: &'a Ty) -> Option<Self> {
        let (item, inclusive) = binding::bounded_range(concrete)?;
        let (TyKind::ValueStruct(owner), TyKind::Builtin(kind)) = (concrete.kind(), item.kind())
        else {
            return None;
        };
        Some(Self {
            owner,
            item,
            width: IntegerType::from_builtin(*kind)?,
            inclusive,
        })
    }
}

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_integer_for(
        &mut self,
        pattern: PatternId,
        source: MirValue,
        range: IntegerRange<'_>,
        body: BlockId,
        demand: &Demand<'_>,
    ) -> Lowered<Option<MirValue>> {
        let IntegerRange {
            owner,
            item,
            width,
            inclusive,
        } = range;
        let substitution = self.struct_substitution(owner)?;
        // Core binding validates the declaration order. All initializers,
        // including an overridden update base, have already run.
        let structure =
            self.catalog
                .structure(&owner.declaration)
                .ok_or(MirLoweringError::MissingBinding(
                    "integer range declaration",
                ))?;
        let [start, end] = structure.fields.as_slice() else {
            return Err(MirLoweringError::MissingBinding("integer range fields"));
        };
        let Normal(start) = self.read_struct_member(source, owner, &substitution, &start.id)?
        else {
            return Ok(Diverged);
        };
        let Normal(end) = self.read_struct_member(source, owner, &substitution, &end.id)? else {
            return Ok(Diverged);
        };
        let (start, end) = (start.value, end.value);
        let current = self.alloc_temp(item.clone())?;
        let header = self.new_block();
        let body_block = self.new_block();
        let step = self.new_block();
        let exit = self.new_block();
        let boolean = Ty::builtin(BuiltinType::Bool);
        let target = if inclusive {
            let cond = self.emit_primitive_binary(BinaryOp::Le, start, end, boolean.clone())?;
            self.set_terminator(Terminator::Branch {
                cond,
                then_block: header,
                else_block: exit,
            });
            self.switch_to_block(header);
            self.jump_with_arguments(body_block, &[(current, start)]);
            body_block
        } else {
            self.jump_with_arguments(header, &[(current, start)]);
            self.switch_to_block(header);
            let cond = self.emit_primitive_binary(BinaryOp::Lt, current, end, boolean.clone())?;
            self.set_terminator(Terminator::Branch {
                cond,
                then_block: body_block,
                else_block: exit,
            });
            header
        };
        self.switch_to_block(body_block);
        let outer_scope = self.current_scope;
        let mut bindings = Vec::new();
        if let Normal(()) =
            self.lower_pattern_decision(pattern, current, item, Some(exit), &mut bindings)?
        {
            self.publish_pattern_bindings(bindings)?;
            self.lower_loop_body(
                body,
                LoopScope {
                    continue_block: step,
                    break_block: exit,
                    exit: LoopExit::Discard,
                    reachable: true,
                },
            )?;
        }
        self.current_scope = outer_scope;
        self.switch_to_block(step);
        if inclusive {
            // A continue on the final item must also bypass the successor.
            let advance = self.new_block();
            let cond = self.emit_primitive_binary(BinaryOp::Eq, current, end, boolean)?;
            self.set_terminator(Terminator::Branch {
                cond,
                then_block: exit,
                else_block: advance,
            });
            self.switch_to_block(advance);
        }
        let one = self.lower_typed_constant(
            lower_scalar(ScalarValue::Integer {
                value: 1,
                ty: width,
            }),
            item.clone(),
        )?;
        let next = self.emit_primitive_binary(BinaryOp::Add, current, one, item.clone())?;
        self.jump_with_arguments(target, &[(current, next)]);
        self.switch_to_block(exit);
        Ok(Normal(self.implicit_unit(demand)?))
    }
}
