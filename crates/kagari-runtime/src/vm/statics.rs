use std::{iter, sync::Arc};

use kagari_bytecode::word::{Opcode, read::PreparedInstruction};
use kagari_exec::abi::representation::SlotBank;
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use thiserror::Error;

use crate::{code::PreparedFunc, heap::GcHeap};

use super::{
    CallFrame, Execution, Fault, FaultOrigin, Location, ReturnTo, Returned,
    call::{CallHandoff, CallPrefix, ScriptCall},
    valid_scalar,
};

#[cfg(test)]
use super::{TypedRoot, Vm};

#[derive(Default)]
pub(super) struct StaticCells {
    cells: Vec<Cell>,
    #[cfg(test)]
    pub(super) fail_root_reserve: bool,
    #[cfg(all(test, feature = "debugger"))]
    pub(super) inspected_initializer: Option<u32>,
}

enum Cell {
    Cold,
    Initializing,
    ReadyScalar(u64),
    // The corresponding heap root bank entry is the only stored reference.
    ReadyRef,
    Failed(Arc<StaticFailure>),
}

#[derive(Debug, Error)]
#[error("{cause}")]
pub(crate) struct StaticFailure {
    cause: Box<str>,
    pub(crate) location: Option<Location>,
}

impl StaticFailure {
    fn new(cause: &str, location: Option<Location>) -> Arc<Self> {
        Arc::new(Self {
            cause: cause[..cause.floor_char_boundary(1024)].into(),
            location,
        })
    }
}

impl StaticCells {
    pub(super) fn len(&self) -> usize {
        self.cells.len()
    }

    /// Reserve both banks before making the new suffix visible. No script,
    /// allocator or publication access can intervene between the commits.
    pub(super) fn extend(&mut self, heap: &mut GcHeap, count: usize) -> Result<(), Fault> {
        let additional = count.checked_sub(self.len()).ok_or(Fault::StaleImage)?;
        if additional == 0 {
            return Ok(());
        }
        self.cells
            .try_reserve(additional)
            .map_err(|_| Fault::AllocationFailure)?;
        #[cfg(test)]
        if self.fail_root_reserve {
            return Err(Fault::AllocationFailure);
        }
        heap.reserve_static_roots(count)?;
        self.cells.resize_with(count, || Cell::Cold);
        heap.commit_static_roots(count);
        Ok(())
    }
}

#[cfg(test)]
impl Vm {
    /// Exercise overwrites of Host cells that ordinary initialization rejects.
    pub(super) fn seed_static_ref(&mut self, slot: u32, value: &TypedRoot) {
        assert_eq!(
            &self.view.revision.static_contract(slot as usize).ty,
            value.ty()
        );
        let cell = &mut self.statics.cells[slot as usize];
        assert!(matches!(cell, Cell::Cold));
        let edge = self.heap.root_slot(value.root()).unwrap();
        // SAFETY: this VM owns the live, exactly typed root and the cold cell.
        unsafe { self.heap.set_static_root(slot, edge) };
        *cell = Cell::ReadyRef;
    }
}

impl Execution<'_> {
    #[cfg(all(test, feature = "debugger"))]
    pub(super) fn record_inspected_initializer(&mut self) {
        self.statics.inspected_initializer = self.scratch.frames.last().and_then(|frame| {
            let ReturnTo::Static(slot) = frame.destination() else {
                return None;
            };
            matches!(self.statics.cells[slot as usize], Cell::Initializing).then_some(slot)
        });
    }

    /// True when the access finished. Otherwise the caller stays at this PC
    /// until the admitted initializer returns and commits its Ready cell.
    pub(super) fn access_static(
        &mut self,
        frame: CallFrame,
        instruction: &PreparedInstruction,
        body: &PreparedFunc,
        from_native: bool,
    ) -> Result<bool, Fault> {
        let op = instruction.opcode();
        let slot = instruction.index();
        let reg = instruction.a() as usize;
        let cell = &mut self.statics.cells[slot as usize];
        match cell {
            Cell::Cold => {
                self.admit_static(frame, body, slot, from_native)?;
                return Ok(false);
            }
            Cell::Initializing => {
                let fault = Fault::StaticCycle(slot);
                let failure =
                    StaticFailure::new(&fault.to_string(), self.location(FaultOrigin::Instruction));
                self.statics.cells[slot as usize] = Cell::Failed(failure);
                return Err(fault);
            }
            Cell::Failed(failure) => {
                return Err(Fault::StaticFailed {
                    slot,
                    failure: failure.clone(),
                });
            }
            Cell::ReadyScalar(bits) => {
                let register = frame.scalar_base as usize + reg;
                match op {
                    Opcode::LoadStaticScalar => self.scratch.scalars[register] = *bits,
                    Opcode::StoreStaticScalar => *bits = self.scratch.scalars[register],
                    _ => unreachable!("verified scalar static access"),
                }
            }
            Cell::ReadyRef => {
                let register = frame.ref_base as usize + reg;
                match op {
                    Opcode::LoadStaticRef => {
                        self.scratch.refs[register] = self.heap.static_root(slot)
                    }
                    Opcode::StoreStaticRef => {
                        // A parked VM store keeps its input in the caller's
                        // frame. Generated code already exported a rooted slot.
                        let value = if from_native {
                            self.scratch.refs[register]
                        } else {
                            self.reference_result(frame, body, reg)?
                        };
                        if value.is_null() {
                            return Err(Fault::InvalidStaticValue(slot));
                        }
                        self.reject_host_storage(&[value])?;
                        // SAFETY: verification and admission establish exact type
                        // and liveness; GC cannot run between load and root commit.
                        unsafe { self.heap.set_static_root(slot, value) };
                    }
                    _ => unreachable!("verified reference static access"),
                }
            }
        }
        Ok(true)
    }

    fn admit_static(
        &mut self,
        caller: CallFrame,
        from: &PreparedFunc,
        slot: u32,
        from_native: bool,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let recipe = self.image.static_recipe(slot as usize);
        let body = recipe.body.function();
        // The active native directory includes every initializer. An earlier
        // recipe still needs its own descriptor view for generated children.
        let (index, retained) = if recipe.image_id() == self.image.image_id()
            && let Some(address) = body.native_index()
        {
            (address, None)
        } else {
            (recipe.body.local(), Some(recipe.clone()))
        };
        // A static has no staged arguments; the handoff preserves all caller
        // locals, including an already evaluated StoreStatic value.
        let call = CallHandoff::new(from, caller, [0, 0]).reserve(
            self.scratch,
            ScriptCall {
                index,
                body,
                retained,
                prefix: CallPrefix::None,
            },
            ReturnTo::Static(slot),
            self.limits,
        )?;
        self.check_cancel()?;
        self.check_reserved_call_stack(&call, body, from_native)?;
        self.statics.cells[slot as usize] = Cell::Initializing;
        call.enter(self.scratch, Some(from), body);
        Ok(())
    }

    pub(super) fn finish_static(&mut self, slot: u32, returned: Returned) -> Result<(), Fault> {
        if let Returned::Ref(value) = returned {
            self.reject_host_storage(&[value])?;
        }
        let cell = &mut self.statics.cells[slot as usize];
        match cell {
            Cell::Initializing => {}
            Cell::Failed(failure) => {
                return Err(Fault::StaticFailed {
                    slot,
                    failure: failure.clone(),
                });
            }
            _ => unreachable!("initializer return has an admitted cell"),
        }
        let ty = &self.image.static_contract(slot as usize).ty;
        *cell = match returned {
            Returned::Unit if matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit)) => {
                Cell::ReadyScalar(0)
            }
            Returned::Scalar(bits) if valid_scalar(ty, bits) => Cell::ReadyScalar(bits),
            Returned::Ref(value)
                if SlotBank::for_value(ty) == SlotBank::Ref && !value.is_null() =>
            {
                // SAFETY: the verified return is the exact declared type and
                // remains live in the retiring frame until this root is set.
                unsafe { self.heap.set_static_root(slot, value) };
                Cell::ReadyRef
            }
            _ => return Err(Fault::InvalidStaticValue(slot)),
        };
        Ok(())
    }

    /// A failed admission never installs a frame and cannot poison its cold cell.
    pub(super) fn fail_initializers(&mut self, failure: impl FnOnce() -> Arc<StaticFailure>) {
        self.fail_initializers_from(0, failure);
    }

    pub(super) fn fail_initializers_from(
        &mut self,
        floor: usize,
        failure: impl FnOnce() -> Arc<StaticFailure>,
    ) {
        let mut active =
            self.scratch.frames[floor..]
                .iter()
                .filter_map(|frame| match frame.destination() {
                    ReturnTo::Static(slot) => Some(slot),
                    ReturnTo::Caller(_) => None,
                });
        if let Some(first) = active.next() {
            let failure = failure();
            for slot in iter::once(first).chain(active) {
                let cell = &mut self.statics.cells[slot as usize];
                if matches!(cell, Cell::Initializing) {
                    *cell = Cell::Failed(failure.clone());
                }
            }
        }
    }
}

pub(super) fn initializer_failure(error: &Fault, location: Option<Location>) -> Arc<StaticFailure> {
    StaticFailure::new(&error.to_string(), location)
}

pub(super) fn abandoned_initializer() -> Arc<StaticFailure> {
    StaticFailure::new("static initialization was abandoned", None)
}
