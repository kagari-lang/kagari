use std::{iter, sync::Arc};

use kagari_bytecode::word::Opcode;
use kagari_exec::abi::representation::SlotBank;
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use thiserror::Error;

use crate::{
    code::{BodyIndex, CodeLease, ProgramImage},
    heap::GcHeap,
};

use super::{
    CallFrame, Execution, Fault, FaultOrigin, Location, ReturnTo, Returned,
    call::{CallPrefix, ScriptCall},
    valid_scalar,
};

#[derive(Default)]
pub(super) struct StaticCells {
    cells: Vec<Cell>,
    #[cfg(test)]
    pub(super) fail_root_reserve: bool,
}

#[derive(Clone)]
pub(super) struct Recipe {
    lease: Arc<CodeLease>,
    body: BodyIndex,
}

impl Recipe {
    pub(super) fn new(code: &Arc<CodeLease>, body: BodyIndex) -> Self {
        Self {
            lease: code.select(body).clone(),
            body,
        }
    }

    pub(super) fn epoch(&self) -> u64 {
        self.lease.epoch()
    }
}

enum Cell {
    Cold(Recipe),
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
    pub(super) fn install_initial(
        &mut self,
        heap: &mut GcHeap,
        image: &ProgramImage,
    ) -> Result<(), Fault> {
        let count = image.static_bindings().len();
        if self.len() == count {
            return Ok(());
        }
        self.reserve(heap, count)?;
        self.append_initial(image);
        self.commit_roots(heap, count);
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        self.cells.len()
    }

    pub(super) fn reserve(&mut self, heap: &mut GcHeap, count: usize) -> Result<(), Fault> {
        let additional = count
            .checked_sub(self.len())
            .expect("stable static slot prefix");
        if additional != 0 {
            self.cells
                .try_reserve(additional)
                .map_err(|_| Fault::AllocationFailure)?;
            #[cfg(test)]
            if self.fail_root_reserve {
                return Err(Fault::AllocationFailure);
            }
            heap.reserve_static_roots(count)?;
        }
        Ok(())
    }

    pub(super) fn append_initial(&mut self, image: &ProgramImage) {
        let bindings = image.static_bindings();
        if self.len() == 0 {
            self.append(
                0,
                bindings
                    .iter()
                    .map(|binding| Recipe::new(&image.code, binding.initializer)),
            );
        } else {
            assert_eq!(self.len(), bindings.len());
        }
    }

    pub(super) fn append(
        &mut self,
        first: usize,
        initializers: impl ExactSizeIterator<Item = Recipe>,
    ) {
        assert_eq!(self.len(), first, "subscriber's introduction history");
        assert!(initializers.len() <= self.cells.capacity() - first);
        self.cells.extend(initializers.map(Cell::Cold));
    }

    pub(super) fn commit_roots(&self, heap: &mut GcHeap, count: usize) {
        assert_eq!(self.len(), count);
        heap.commit_static_roots(count);
    }
}

impl Execution<'_> {
    /// True when the access finished. Otherwise the caller stays at this PC
    /// until the admitted initializer returns and commits its Ready cell.
    pub(super) fn access_static(
        &mut self,
        frame: CallFrame,
        op: Opcode,
        slot: u32,
        reg: u32,
        from_native: bool,
    ) -> Result<bool, Fault> {
        let cell = &mut self.statics.cells[slot as usize];
        match cell {
            Cell::Cold(_) => {
                self.admit_static(frame, slot, from_native)?;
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
                let register = frame.scalar_base as usize + reg as usize;
                match op {
                    Opcode::LoadStaticScalar => self.scratch.scalars[register] = *bits,
                    Opcode::StoreStaticScalar => *bits = self.scratch.scalars[register],
                    _ => unreachable!("verified scalar static access"),
                }
            }
            Cell::ReadyRef => {
                let register = frame.ref_base as usize + reg as usize;
                match op {
                    Opcode::LoadStaticRef => {
                        self.scratch.refs[register] = self.heap.static_root(slot)
                    }
                    Opcode::StoreStaticRef => {
                        let value = self.scratch.refs[register];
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
        slot: u32,
        from_native: bool,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let Cell::Cold(recipe) = &self.statics.cells[slot as usize] else {
            unreachable!("cold recipe")
        };
        let body = recipe.lease.body(recipe.body).expect("linked initializer");
        let retained =
            (recipe.lease.image_id() != self.image.image_id()).then(|| recipe.lease.clone());
        // A static has no staged arguments; the handoff preserves all caller
        // locals, including an already evaluated StoreStatic value.
        let call = self.call_handoff(caller, [0, 0]).reserve(
            self.scratch,
            ScriptCall {
                index: recipe.body,
                body,
                retained,
                prefix: CallPrefix::None,
            },
            ReturnTo::Static(slot),
            self.limits,
        )?;
        self.check_cancel()?;
        self.check_reserved_call_stack(&call, from_native)?;
        self.statics.cells[slot as usize] = Cell::Initializing;
        call.enter(self.scratch, &self.image.code);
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
        let ty = &self.image.static_bindings()[slot as usize].contract.ty;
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
