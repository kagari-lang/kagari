//! Checked String loans and quota-accounted builders for generic Native calls.

use std::{cell::RefCell, mem, ops::Range};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    heap::{
        GcError,
        storage::{StringBuilder, native::lanes::LaneValue},
        string_scratch::StringScratch,
    },
    native::binding::NativeFault,
    vm::{Execution, Fault, check_execution_cancel},
};

use super::{
    GenericCtx, GenericValue, PendingRoot, Scope, ValueData, poll_allocation, type_mismatch,
};

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// Read an exact, already rooted String without copying. The immutable text
    /// loan cannot escape the callback or be held while reentering this context.
    pub fn with_string<R>(
        &self,
        value: &GenericValue<'_>,
        read: impl FnOnce(&str) -> R,
    ) -> Result<R, NativeFault> {
        Ok(read(self.string(value)?))
    }

    /// Build one rooted String from UTF-8 appends in a fresh temporary scope.
    /// The byte buffer is charged at capacity, including across callbacks and
    /// collection, at growth peaks, and during final allocation. It is released
    /// on success, trap, cancellation or unwind. Nested builders shadow it.
    pub fn with_string_builder(
        &mut self,
        run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<(), NativeFault>,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        self.execution.check_reentry_failure()?;
        let token = self.string_token()?;
        let mut scope = Scope::new(Some(&self.scope), None)?;
        let mut builder = BuilderScope {
            execution: self.execution,
            scratch: RefCell::default(),
        };
        scope.string = Some(&builder.scratch);
        Self::run_temp_scope(
            builder.execution,
            self.prepared,
            self.selected,
            self.bases,
            scope,
            run,
        )?;
        let scratch = builder.scratch.get_mut();
        let execution = &mut *builder.execution;
        execution.check_reentry_failure()?;
        let mut root = PendingRoot::new(execution, true)?;
        poll_allocation(root.execution, scratch.output_bytes()?)?;
        let cancel = root.execution.cancel;
        let slot = root
            .execution
            .heap
            .finish_string_scratch(scratch, || check_cancel(cancel))?;
        root.set(slot);
        let index = root.keep();
        drop(root);
        drop(builder);
        Ok(self.mint(ValueData {
            token,
            carrier: LaneValue::Ref(index),
            storage: None,
        }))
    }

    /// Append Rust text to the innermost active builder. May collect and checks
    /// cancellation at bounded intervals during growth and copying.
    pub fn append_text(&mut self, text: &str) -> Result<(), NativeFault> {
        let scratch = self.scope.string_builder()?;
        reserve(self.execution, scratch, text.len())?;
        scratch.borrow_mut().append(text, || self.check_cancel())
    }

    /// Append an exact, rooted script String to the innermost active builder.
    /// The loan is acquired after any growth safepoint and no detached copy is made.
    pub fn append_string(&mut self, value: &GenericValue<'_>) -> Result<(), NativeFault> {
        let scratch = self.scope.string_builder()?;
        let len = self.with_string(value, str::len)?;
        reserve(self.execution, scratch, len)?;
        self.with_string(value, |text| {
            scratch.borrow_mut().append(text, || self.check_cancel())
        })?
    }

    /// Materialize a cursor's selected range directly into the final String.
    pub(crate) fn string_range(
        &mut self,
        source: &GenericValue<'_>,
        range: Range<usize>,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let token = self.string_token()?;
        let len = self
            .string(source)?
            .get(range.clone())
            .ok_or_else(type_mismatch)?
            .len();
        let len = u32::try_from(len).map_err(|_| Fault::StringTooLong)?;
        let mut builder =
            StringBuilder::new_with_poll(len, |upcoming| poll_allocation(self.execution, upcoming))
                .map_err(|fault| match fault {
                    Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
                    fault => fault,
                })?;
        let text = &self.string(source)?[range];
        let mut offset = 0;
        while offset < text.len() {
            self.check_cancel()?;
            let end = text.floor_char_boundary(offset.saturating_add(4096));
            builder.push(&text[offset..end]);
            offset = end;
        }
        let mut root = PendingRoot::new(self.execution, true)?;
        let slot = root.execution.heap.finish_string(builder)?;
        root.set(slot);
        let index = root.keep();
        drop(root);
        Ok(self.mint(ValueData {
            token,
            carrier: LaneValue::Ref(index),
            storage: None,
        }))
    }

    fn string(&self, value: &GenericValue<'_>) -> Result<&str, NativeFault> {
        let LaneValue::Ref(index) = self.checked(value, self.string_token()?)? else {
            return Err(type_mismatch());
        };
        let heap = &self.execution.heap;
        // SAFETY: the checked value belongs to an active scope and the shared
        // heap borrow prevents a safepoint for the duration of the loan.
        Ok(unsafe { heap.string(heap.scoped_slot(index)) }?)
    }

    fn string_token(&self) -> Result<u32, NativeFault> {
        self.execution
            .image
            .native_storage()
            .type_token(&Ty::builtin(BuiltinType::String))
            .ok_or_else(type_mismatch)
    }
}

impl Scope<'_> {
    fn string_builder(&self) -> Result<&RefCell<StringScratch>, NativeFault> {
        self.ancestors()
            .find_map(|scope| scope.string)
            .ok_or(NativeFault::Failed(
                "no active generic Native String builder",
            ))
    }
}

fn reserve(
    execution: &mut Execution<'_>,
    scratch: &RefCell<StringScratch>,
    extra: usize,
) -> Result<(), NativeFault> {
    execution.check_reentry_failure()?;
    let mut scratch = scratch.borrow_mut();
    if let Some(layout) = scratch.growth_layout(extra)? {
        // Scratch contains no heap edges or loans across this safepoint.
        poll_allocation(execution, layout.size())?;
        let cancel = execution.cancel;
        execution
            .heap
            .grow_string_scratch(&mut scratch, layout, || check_cancel(cancel))?;
    }
    Ok(())
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), NativeFault> {
    check_execution_cancel(cancel).map_err(Into::into)
}

struct BuilderScope<'run, 'vm> {
    execution: &'run mut Execution<'vm>,
    scratch: RefCell<StringScratch>,
}

impl Drop for BuilderScope<'_, '_> {
    fn drop(&mut self) {
        self.execution
            .heap
            .release_string_scratch(mem::take(self.scratch.get_mut()));
    }
}
