use std::{iter, sync::Arc};

use kagari_bytecode::compact::{program::SlotBank, word::Opcode};
use kagari_exec::ids::FunctionRef;
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use thiserror::Error;

use crate::kernel::{
    code::ProgramImage,
    heap::{GcHeap, GcSlot},
};

use super::{CallFrame, Execution, Fault, Location, ReturnTo, Returned, valid_scalar};

#[derive(Default)]
pub(super) struct StaticCells(Vec<Cell>);

struct Recipe {
    image: Arc<ProgramImage>,
    function: FunctionRef,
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
pub(in crate::kernel) struct StaticFailure {
    cause: Box<str>,
    pub(in crate::kernel) location: Option<Location>,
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
        image: &Arc<ProgramImage>,
    ) -> Result<(), Fault> {
        self.prepare(heap, image.static_bindings().len())?;
        self.append(image);
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn prepare(&mut self, heap: &mut GcHeap, count: usize) -> Result<(), Fault> {
        let additional = count
            .checked_sub(self.len())
            .expect("stable static slot prefix");
        if additional != 0 {
            self.0
                .try_reserve(additional)
                .map_err(|_| Fault::AllocationFailure)?;
            heap.prepare_static_roots(count)?;
        }
        Ok(())
    }

    /// Requires pre-reservation for the complete adopted suffix, including roots.
    pub(super) fn append(&mut self, image: &Arc<ProgramImage>) {
        let bindings = &image.static_bindings()[self.len()..];
        for binding in bindings {
            self.0.push(Cell::Cold(Recipe {
                image: image.clone(),
                function: binding.initializer,
            }));
        }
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
    ) -> Result<bool, Fault> {
        let cell = &mut self.statics.0[slot as usize];
        match cell {
            Cell::Cold(_) => {
                self.admit_static(frame, slot)?;
                return Ok(false);
            }
            Cell::Initializing => {
                let fault = Fault::StaticCycle(slot);
                let failure = StaticFailure::new(&fault.to_string(), self.location());
                self.statics.0[slot as usize] = Cell::Failed(failure);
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

    fn admit_static(&mut self, caller: CallFrame, slot: u32) -> Result<(), Fault> {
        self.poll()?;
        let Cell::Cold(recipe) = &self.statics.0[slot as usize] else {
            unreachable!("cold recipe")
        };
        let body = recipe
            .image
            .function(recipe.function)
            .expect("linked initializer");
        let from = self.body(caller);
        // Verified static accesses have a clean outgoing window. Keep all of
        // the caller's locals, including a store's already-evaluated operand.
        let bases = [
            caller.ref_base as usize + from.total_refs,
            caller.scalar_base as usize + from.total_scalars,
        ];
        let retain = recipe.image.image_id() != self.image.image_id();
        let image = self.scratch.image_index(retain)?;
        let frame = CallFrame::new(
            recipe.function,
            body.entry_pc,
            image,
            bases,
            ReturnTo::Static(slot),
        )?;
        let [refs, scalars] = frame.bank_ends(body)?;
        self.scratch.reserve(refs, scalars, retain, self.limits)?;
        if retain {
            self.scratch.images.push(recipe.image.clone());
        }
        self.scratch.refs.resize(refs, GcSlot::NULL);
        self.scratch.refs[bases[0]..].fill(GcSlot::NULL);
        self.scratch.scalars.resize(scalars, 0);
        self.statics.0[slot as usize] = Cell::Initializing;
        self.scratch.frames.push(frame);
        self.poll()
    }

    pub(super) fn finish_static(&mut self, slot: u32, returned: Returned) -> Result<(), Fault> {
        let cell = &mut self.statics.0[slot as usize];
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
        let mut active = self
            .scratch
            .frames
            .iter()
            .filter_map(|frame| match frame.destination() {
                ReturnTo::Static(slot) => Some(slot),
                ReturnTo::Caller(_) => None,
            });
        if let Some(first) = active.next() {
            let failure = failure();
            for slot in iter::once(first).chain(active) {
                let cell = &mut self.statics.0[slot as usize];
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
