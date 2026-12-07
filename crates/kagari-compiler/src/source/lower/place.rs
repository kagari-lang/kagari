use crate::source::elaborate::model::{CheckedPlaceKind, IndexWrite, ValueBinding};
use crate::source::lower::{MirLoweringError, state::FunctionLowerer};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    abi::representation::semantic_representation, numeric_exec::NumericOperation,
    operations::BinaryOp,
};
use kagari_hir::hir::{expr::ops::BinaryOp as HirBinaryOp, ids::PlaceId};
use kagari_mir::{
    function::MirCarrier,
    ids::{LocalId, ModuleSlotId},
    instruction::{AggregateFieldRef, Instruction, MirValue, PathRef},
};

use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

use std::slice;

pub(super) struct PreparedPlace {
    host_path: Option<(PathRef, Ty)>,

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
    tuple_base: bool,
}

enum ProjectionKind {
    Field(AggregateFieldRef),
    Index(MirValue),
    AppliedIndex {
        index: MirValue,
        receiver: Ty,
        read: NominalTy,
        write: (NominalTy, DefinitionId),
    },
}

impl FunctionLowerer<'_, '_> {
    /// Capture identity-bearing roots and dynamic indexes once, before RHS code.
    /// `None` means target evaluation terminated control flow; no location exists.
    pub(super) fn prepare_place(
        &mut self,
        id: PlaceId,
    ) -> Result<Option<PreparedPlace>, MirLoweringError> {
        self.prepare_place_inner(id, false)
    }

    fn prepare_place_inner(
        &mut self,
        id: PlaceId,
        projected: bool,
    ) -> Result<Option<PreparedPlace>, MirLoweringError> {
        let place = self.source_body().places[&id].clone();
        match place.kind {
            CheckedPlaceKind::Binding(binding) => {
                let binding = match binding {
                    ValueBinding::Static(declaration) => {
                        let slot = self.planner.static_slot(declaration)?;
                        // Initialization occurs before RHS evaluation, even for plain assignment.
                        let value = self.load_static(slot);
                        return Ok(Some(PreparedPlace {
                            host_path: None,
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
                Ok(Some(PreparedPlace {
                    host_path: None,
                    root,
                    projections: Vec::new(),
                }))
            }
            CheckedPlaceKind::Value(expr) => {
                let value = self.lower_expr(expr)?;
                if self.current_block_terminated() {
                    return Ok(None);
                }
                Ok(Some(PreparedPlace {
                    host_path: None,
                    root: Root::Value(value),
                    projections: Vec::new(),
                }))
            }
            CheckedPlaceKind::Field { base, field } => {
                let Some(mut place) = self.prepare_projection_base(base)? else {
                    return Ok(None);
                };
                let receiver_ty = self.source_body().places[&base].ty.clone();
                place.projections.push(Projection {
                    kind: ProjectionKind::Field(self.aggregate_field_ref(&field, &receiver_ty)?),
                    ty: self.place_semantic_type(id)?,
                    tuple_base: false,
                });
                Ok(Some(place))
            }
            CheckedPlaceKind::Index {
                base,
                index,
                operation,
            } => {
                let Some(mut place) = self.prepare_projection_base(base)? else {
                    return Ok(None);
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
                    let index = self.lower_expr(index)?;
                    if self.current_block_terminated() {
                        return Ok(None);
                    }
                    place.projections.push(Projection {
                        kind: ProjectionKind::AppliedIndex {
                            index,
                            receiver,
                            read,
                            write,
                        },
                        ty: self.place_semantic_type(id)?,
                        tuple_base: false,
                    });
                    return Ok(Some(place));
                }
                if let IndexWrite::ReadMethod(interface) = operation {
                    let value = self.read_prepared_place(&place)?;
                    let index = self.lower_expr(index)?;
                    if self.current_block_terminated() {
                        return Ok(None);
                    }
                    let method = self.protocol_method(Protocol::Index, 0)?;
                    let value = self.lower_applied_operator(
                        interface,
                        receiver_type,
                        &method,
                        &[value, index],
                    )?;
                    return Ok(Some(PreparedPlace {
                        host_path: None,
                        root: Root::Value(value),
                        projections: vec![],
                    }));
                }
                let index = self.lower_expr(index)?;
                if self.current_block_terminated() {
                    return Ok(None);
                }
                place.projections.push(Projection {
                    kind: ProjectionKind::Index(index),
                    ty: self.place_semantic_type(id)?,
                    tuple_base: matches!((receiver_type).kind(), TyKind::Tuple(_)),
                });
                Ok(Some(place))
            }
            CheckedPlaceKind::Host(checked) => {
                let Some(mut prepared) = self.prepare_projection_base(checked.root)? else {
                    return Ok(None);
                };
                let (declaration, contract_fingerprint) =
                    self.planner
                        .bind_host_fields(checked.owner, &checked.fields, true)?;
                let ty = self.place_semantic_type(id)?;
                let path = PathRef {
                    declaration: Some(declaration),
                    contract_fingerprint,
                    root_ty: semantic_representation(&self.place_semantic_type(checked.root)?),
                    result_ty: semantic_representation(&ty),
                    read_only: false,
                    debug_name: "host path write".into(),
                };
                prepared.host_path = Some((path, ty));
                Ok(Some(prepared))
            }
            CheckedPlaceKind::Diverging {
                base,
                read_base,
                value,
            } => {
                if let Some(base) = base {
                    let Some(prepared) = self.prepare_place_inner(base, true)? else {
                        return Ok(None);
                    };
                    if read_base {
                        self.read_prepared_place(&prepared)?;
                    }
                }
                if let Some(value) = value {
                    self.lower_expr(value)?;
                    if self.current_block_terminated() {
                        return Ok(None);
                    }
                }
                Err(MirLoweringError::MissingBinding(
                    "diverging place preparation completed",
                ))
            }
        }
    }

    fn prepare_projection_base(
        &mut self,
        base: PlaceId,
    ) -> Result<Option<PreparedPlace>, MirLoweringError> {
        // A Host place commits through its whole adapter. Appending an aggregate
        // projection would silently commit to the prefix instead of the target.
        if matches!(
            self.source_body().places[&base].kind,
            CheckedPlaceKind::Host(_)
        ) {
            return Err(MirLoweringError::MissingBinding(
                "additional projection requires a complete checked Host mutation path",
            ));
        }
        self.prepare_place_inner(base, true)
    }

    /// Resolve the current value of a captured location without recomputing root or indexes.
    fn read_prepared_place(&mut self, place: &PreparedPlace) -> Result<MirValue, MirLoweringError> {
        let mut value = match place.root {
            Root::Static { value, .. } | Root::Value(value) => value,
            Root::Local(local) | Root::Cell(local) => self.read_local(local)?,
        };
        for projection in &place.projections {
            value = self.read_projection(value, projection)?;
        }
        if let Some((path, ty)) = &place.host_path {
            let mut path = path.clone();
            path.read_only = true;
            let dst = self.alloc_temp(ty.clone());
            self.emit(Instruction::ReadPath {
                dst,
                root_or_view: value,
                dynamic_args: Default::default(),
                path,
            });
            value = dst;
        }
        Ok(value)
    }

    pub(super) fn commit_place(
        &mut self,
        mut place: PreparedPlace,
        op: Option<HirBinaryOp>,
        numeric: Option<NumericOperation>,
        rhs: MirValue,
    ) -> Result<(), MirLoweringError> {
        if let Some((path, _)) = place.host_path.take() {
            // Resolve just the prefix here: RHS effects may have replaced an
            // intermediate element. The adapter itself reads/modifies the leaf.
            let root_or_view = self.read_prepared_place(&place)?;
            if let Some(op) = op {
                self.emit(Instruction::ModifyPath {
                    dst: None,
                    root_or_view,
                    path,
                    dynamic_args: Default::default(),
                    op: numeric
                        .map(BinaryOp::Numeric)
                        .unwrap_or_else(|| Self::lower_binary_op(op)),
                    value: rhs,
                });
            } else {
                self.emit(Instruction::SetPath {
                    root_or_view,
                    path,
                    dynamic_args: Default::default(),
                    value: rhs,
                });
            }
            return Ok(());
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
        let mut base = root;
        let mut path = Vec::new();
        let count = place.projections.len();
        for (index, projection) in place.projections.into_iter().enumerate() {
            let next = if index + 1 < count {
                Some(self.read_projection(base, &projection)?)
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
                Some((base, projection)) => self.read_projection(*base, projection)?,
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
        for (base, projection) in path.into_iter().rev() {
            match projection.kind {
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
                    self.lower_applied_operator(
                        interface,
                        receiver,
                        &method,
                        &[base, index, result],
                    )?;
                }
                ProjectionKind::Index(index) => self.emit(Instruction::WriteAggregateIndex {
                    base,
                    index,
                    value: result,
                }),
            }
            if !projection.tuple_base {
                return Ok(());
            }
            result = base;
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

    fn read_projection(
        &mut self,
        base: MirValue,
        projection: &Projection,
    ) -> Result<MirValue, MirLoweringError> {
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
        let dst = self.alloc_temp(projection.ty.clone());
        match &projection.kind {
            ProjectionKind::AppliedIndex { .. } => unreachable!("handled applied projection"),
            ProjectionKind::Field(field) => self.emit(Instruction::ReadAggregateField {
                dst,
                base,
                field: field.clone(),
            }),
            ProjectionKind::Index(index) => self.emit(Instruction::ReadAggregateIndex {
                dst,
                base,
                index: *index,
            }),
        }
        Ok(dst)
    }
}
