use crate::source::elaborate::model::{
    CheckedExprKind, CheckedPlaceKind, IndexWrite, ValueBinding,
};
use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Demand, Lowered,
    },
    state::FunctionLowerer,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    declarations::host::HostFieldRef, numeric_exec::NumericOperation, operations::BinaryOp,
};
use kagari_hir::hir::{expr::ops::BinaryOp as HirBinaryOp, ids::PlaceId};
use kagari_mir::{
    function::MirCarrier,
    ids::{LocalId, ModuleSlotId},
    instruction::{AggregateFieldRef, Constant, Instruction, MirValue, ValueBuffer},
};
use kagari_sema::typeck::scalar::ScalarValue;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use std::slice;

pub(super) struct PreparedPlace {
    root: Root,
    projections: Vec<Projection>,
}

enum Root {
    Local(LocalId),
    Cell(LocalId),
    Static { slot: ModuleSlotId, value: MirValue },
    Value(MirValue),
}

struct Projection {
    kind: ProjectionKind,
    ty: Ty,
}

enum ProjectionKind {
    Field(AggregateFieldRef),
    HostField(HostFieldRef),
    Index(MirValue),
    Tuple {
        index: MirValue,
        position: usize,
    },
    AppliedIndex {
        index: MirValue,
        receiver: Ty,
        read: NominalTy,
        write: (NominalTy, DefinitionId),
    },
}

impl FunctionLowerer<'_, '_> {
    /// Capture identity-bearing roots and dynamic indexes once, before RHS code.
    /// `Diverged` means target evaluation terminated control flow; no location exists.
    pub(super) fn prepare_place(&mut self, id: PlaceId) -> Lowered<PreparedPlace> {
        self.prepare_place_inner(id, false)
    }

    fn prepare_place_inner(&mut self, id: PlaceId, projected: bool) -> Lowered<PreparedPlace> {
        let place = self.source_body().places[&id].clone();
        match place.kind {
            CheckedPlaceKind::Binding(binding) => {
                let binding = match binding {
                    ValueBinding::Static(declaration) => {
                        let slot = self.planner.static_slot(declaration)?;
                        // Initialization occurs before RHS evaluation, even for plain assignment.
                        let value = self.load_static(slot);
                        return Ok(Normal(PreparedPlace {
                            root: Root::Static { slot, value },
                            projections: Vec::new(),
                        }));
                    }
                    ValueBinding::Lexical(binding) => binding,
                };
                let local = self.lookup_binding(binding)?;
                let is_cell =
                    self.function.carriers.locals.get(&local.index()) == Some(&MirCarrier::Cell);
                // Identity semantics belong to the instantiated receiver, including
                // roots declared as generic parameters or associated projections.
                let root = if projected
                    && matches!(
                        self.local_type(local)?.kind(),
                        TyKind::Trait(_)
                            | TyKind::NativeObject(_)
                            | TyKind::Struct(_)
                            | TyKind::Array(_)
                            | TyKind::Host(_)
                    ) {
                    Root::Value(self.read_local(local)?)
                } else if is_cell {
                    Root::Cell(local)
                } else {
                    Root::Local(local)
                };
                Ok(Normal(PreparedPlace {
                    root,
                    projections: Vec::new(),
                }))
            }
            CheckedPlaceKind::Value(expr) => {
                let Normal(value) = self.lower_expr(expr)? else {
                    return Ok(Diverged);
                };
                Ok(Normal(PreparedPlace {
                    root: Root::Value(value),
                    projections: Vec::new(),
                }))
            }
            CheckedPlaceKind::Field { base, field } => {
                let Normal(mut place) = self.prepare_place_inner(base, true)? else {
                    return Ok(Diverged);
                };
                let receiver_ty = self.source_body().places[&base].ty.clone();
                place.projections.push(Projection {
                    kind: ProjectionKind::Field(self.aggregate_field_ref(&field, &receiver_ty)?),
                    ty: self.place_semantic_type(id)?,
                });
                Ok(Normal(place))
            }
            CheckedPlaceKind::Index {
                base,
                index,
                operation,
            } => {
                let Normal(mut place) = self.prepare_place_inner(base, true)? else {
                    return Ok(Diverged);
                };
                let receiver_type = self.source_body().places[&base].ty.clone();
                let receiver = self
                    .planner
                    .arguments(
                        slice::from_ref(&receiver_type),
                        &self.instance.substitution,
                        self.function.debug.source_span,
                    )?
                    .remove(0);
                if let IndexWrite::Method {
                    read,
                    write,
                    setter,
                } = operation
                {
                    let write = (write, setter);
                    let Normal(index) = self.lower_expr(index)? else {
                        return Ok(Diverged);
                    };
                    place.projections.push(Projection {
                        kind: ProjectionKind::AppliedIndex {
                            index,
                            receiver,
                            read,
                            write,
                        },
                        ty: self.place_semantic_type(id)?,
                    });
                    return Ok(Normal(place));
                }
                if let IndexWrite::ReadMethod(interface) = operation {
                    let Normal(value) = self.read_prepared_place(&place)? else {
                        return Ok(Diverged);
                    };
                    let Normal(index) = self.lower_expr(index)? else {
                        return Ok(Diverged);
                    };
                    let method = self.protocol_method(Protocol::Index, 0)?;
                    let Normal(value) = self.lower_applied_operator(
                        interface,
                        receiver_type,
                        &method,
                        &[value, index],
                    )?
                    else {
                        return Ok(Diverged);
                    };
                    return Ok(Normal(PreparedPlace {
                        root: Root::Value(value),
                        projections: vec![],
                    }));
                }
                let Normal(value) = self.lower_expr(index)? else {
                    return Ok(Diverged);
                };
                let kind = if matches!(receiver.kind(), TyKind::Tuple(_)) {
                    let body = self.source_body();
                    let CheckedExprKind::Constant(ScalarValue::Integer {
                        value: position, ..
                    }) = &body.operation(body.results[&index]).kind
                    else {
                        return Err(MirLoweringError::MissingBinding("constant tuple index"));
                    };
                    ProjectionKind::Tuple {
                        index: value,
                        position: usize::try_from(*position)
                            .map_err(|_| MirLoweringError::MissingBinding("valid tuple index"))?,
                    }
                } else {
                    ProjectionKind::Index(value)
                };
                place.projections.push(Projection {
                    kind,
                    ty: self.place_semantic_type(id)?,
                });
                Ok(Normal(place))
            }
            CheckedPlaceKind::HostField(checked) => {
                let Normal(mut place) = self.prepare_place_inner(checked.receiver, true)? else {
                    return Ok(Diverged);
                };
                place.projections.push(Projection {
                    kind: ProjectionKind::HostField(checked.field),
                    ty: self.place_semantic_type(id)?,
                });
                Ok(Normal(place))
            }
            CheckedPlaceKind::Diverging {
                base,
                read_base,
                value,
            } => {
                if let Some(base) = base {
                    let Normal(prepared) = self.prepare_place_inner(base, true)? else {
                        return Ok(Diverged);
                    };
                    if read_base && let Diverged = self.read_prepared_place(&prepared)? {
                        return Ok(Diverged);
                    }
                }
                if let Some(value) = value
                    && let Diverged = self.lower_expr(value)?
                {
                    return Ok(Diverged);
                }
                Err(MirLoweringError::MissingBinding(
                    "diverging place preparation completed",
                ))
            }
        }
    }

    /// Resolve the current value of a captured location without recomputing root or indexes.
    fn read_prepared_place(&mut self, place: &PreparedPlace) -> Lowered {
        let mut value = match place.root {
            Root::Static { value, .. } | Root::Value(value) => value,
            Root::Local(local) | Root::Cell(local) => self.read_local(local)?,
        };
        for projection in &place.projections {
            let Normal(next) = self.read_projection(value, projection)? else {
                return Ok(Diverged);
            };
            value = next;
        }

        Ok(Normal(value))
    }

    pub(super) fn commit_place(
        &mut self,
        place: PreparedPlace,
        op: Option<HirBinaryOp>,
        numeric: Option<NumericOperation>,
        rhs: MirValue,
    ) -> Result<(), MirLoweringError> {
        if op.is_some()
            && matches!(
                place.projections.last().map(|projection| &projection.kind),
                Some(ProjectionKind::HostField(_))
            )
        {
            return Err(MirLoweringError::UnsupportedStatement(
                "compound assignment to Host field",
            ));
        }
        // Rebinding an object variable still targets the slot, not its old object.
        let root = match place.root {
            Root::Local(local) => {
                if place.projections.is_empty() && op.is_none() {
                    self.emit(Instruction::StoreLocal { local, src: rhs });
                    return Ok(());
                }
                self.load_local(local)?
            }
            Root::Cell(local) => {
                let cell = self.load_local(local)?;
                if place.projections.is_empty() && op.is_none() {
                    self.emit(Instruction::WriteCell { cell, value: rhs });
                    return Ok(());
                }
                self.read_cell(cell)?
            }
            Root::Static { value, .. } | Root::Value(value) => value,
        };
        // RHS effects may have replaced intermediate elements or Host children.
        // Traverse the current location using the previously captured operands.
        let mut base = root;
        let mut path = Vec::new();
        let count = place.projections.len();
        for (index, projection) in place.projections.into_iter().enumerate() {
            let next = if index + 1 < count {
                let Normal(next) = self.read_projection(base, &projection)? else {
                    return Ok(());
                };
                Some(next)
            } else {
                None
            };
            path.push((base, projection));
            if let Some(next) = next {
                base = next;
            }
        }
        let mut result = if let Some(op) = op {
            let current = match path.last() {
                Some((base, projection)) => {
                    let Normal(current) = self.read_projection(*base, projection)? else {
                        return Ok(());
                    };
                    current
                }
                None => root,
            };
            let dst = self.alloc_temp(self.register_type(current)?.clone());
            self.emit(Instruction::Binary {
                dst,
                op: numeric
                    .map(BinaryOp::Numeric)
                    .unwrap_or_else(|| Self::lower_binary_op(op)),
                lhs: current,
                rhs,
            });
            dst
        } else {
            rhs
        };
        // Tuple changes are prepared in temporary values. Only the first enclosing
        // mutable object or local slot commits; identity-bearing ancestors need no rewrite.
        for (depth, (base, projection)) in path.into_iter().rev().enumerate() {
            match projection.kind {
                ProjectionKind::HostField(field) => {
                    if depth != 0 {
                        return Err(MirLoweringError::UnsupportedStatement(
                            "tuple copyback through a Host field",
                        ));
                    }
                    self.planner
                        .verify_host_field(&field, &projection.ty, true)?;
                    self.emit(Instruction::HostSetField {
                        receiver: base,
                        field,
                        value: result,
                    });
                }
                ProjectionKind::Field(field) => self.emit(Instruction::WriteAggregateField {
                    base,
                    field,
                    value: result,
                }),
                ProjectionKind::AppliedIndex {
                    index,
                    receiver,
                    write,
                    ..
                } => {
                    let (interface, method) = write;
                    let _ = self.lower_applied_method(
                        interface,
                        receiver,
                        &method,
                        &[],
                        &[base, index, result],
                        &Demand::Discard,
                    )?;
                }
                ProjectionKind::Index(index) => self.emit(Instruction::WriteAggregateIndex {
                    base,
                    index,
                    value: result,
                }),
                ProjectionKind::Tuple { position, .. } => {
                    let Normal(tuple) = self.replace_tuple_element(base, position, result)? else {
                        return Ok(());
                    };
                    result = tuple;
                    continue;
                }
            }
            return Ok(());
        }
        match place.root {
            Root::Local(local) => {
                self.emit(Instruction::StoreLocal { local, src: result });
                Ok(())
            }
            Root::Cell(local) => {
                let cell = self.load_local(local)?;
                self.emit(Instruction::WriteCell {
                    cell,
                    value: result,
                });
                Ok(())
            }
            Root::Static { slot, .. } => {
                self.emit(Instruction::StoreModule { slot, src: result });
                Ok(())
            }
            Root::Value(_) => Err(MirLoweringError::UnsupportedStatement(
                "temporary value is not an assignment slot",
            )),
        }
    }

    fn replace_tuple_element(
        &mut self,
        base: MirValue,
        position: usize,
        replacement: MirValue,
    ) -> Lowered {
        let ty = self.register_type(base)?.clone();
        let TyKind::Tuple(items) = ty.kind() else {
            return Err(MirLoweringError::MissingBinding("tuple update receiver"));
        };
        if position >= items.len() {
            return Err(MirLoweringError::MissingBinding("valid tuple index"));
        }
        // Reconstruction defines a new SSA value. Updating the base register would
        // make copy propagation change which aliases observe the assignment.
        let mut elements = ValueBuffer::new();
        for (item, item_ty) in items.iter().enumerate() {
            self.planner.check()?;
            if item == position {
                elements.push(replacement);
            } else {
                if item_ty.is_never() {
                    return Ok(self.diverge());
                }
                let index = i32::try_from(item)
                    .map_err(|_| MirLoweringError::MissingBinding("valid tuple index"))?;
                let index = self.lower_constant(Constant::I32(index), BuiltinType::I32);
                let dst = self.alloc_temp(item_ty.clone());
                self.emit(Instruction::ReadAggregateIndex { dst, base, index });
                elements.push(dst);
            }
        }
        let dst = self.alloc_temp(ty);
        self.emit(Instruction::MakeTuple { dst, elements });
        Ok(Normal(dst))
    }

    fn read_projection(&mut self, base: MirValue, projection: &Projection) -> Lowered {
        if let ProjectionKind::AppliedIndex {
            index,
            receiver,
            read,
            ..
        } = &projection.kind
        {
            let method = self.protocol_method(Protocol::Index, 0)?;
            return self.lower_applied_operator(
                read.clone(),
                receiver.clone(),
                &method,
                &[base, *index],
            );
        }
        if projection.ty.is_never() {
            return Ok(self.diverge());
        }
        let dst = self.alloc_temp(projection.ty.clone());
        match &projection.kind {
            ProjectionKind::AppliedIndex { .. } => unreachable!("handled applied projection"),
            ProjectionKind::Field(field) => self.emit(Instruction::ReadAggregateField {
                dst,
                base,
                field: field.clone(),
            }),
            ProjectionKind::HostField(field) => {
                self.planner
                    .verify_host_field(field, &projection.ty, false)?;
                self.emit(Instruction::HostGetField {
                    dst,
                    receiver: base,
                    field: field.clone(),
                });
            }
            ProjectionKind::Index(index) | ProjectionKind::Tuple { index, .. } => {
                self.emit(Instruction::ReadAggregateIndex {
                    dst,
                    base,
                    index: *index,
                })
            }
        }
        Ok(Normal(dst))
    }
}
