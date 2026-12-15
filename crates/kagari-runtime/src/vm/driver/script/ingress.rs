//! Additional low-level witnesses for scheduler and Task await contracts.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::SlotBank;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    heap::GcHeap,
    task::{
        PendingFuture,
        scope::{SpawnError, task_type},
    },
    vm::{
        Fault, TypedRoot, Vm,
        driver::{TaskScope, future_output, input::FutureInput},
        poll_heap,
    },
};

use super::{ScriptAdmission, TaskRuntime};

#[test]
fn failed_result_preparation_does_not_claim_or_enqueue() {
    let mut runtime = TaskRuntime::default();
    let mut heap = GcHeap::new();
    let owner = runtime.open_scope();
    let scope = owner.capability();
    let output = Ty::builtin(BuiltinType::I32);
    let (pending, _completion) = PendingFuture::new(output.clone()).unwrap();
    let slot = heap.alloc_pending_future(pending).unwrap();
    // SAFETY: the Future is fresh and this test keeps it alive across admission.
    let _root = unsafe { heap.root(slot) }.unwrap();
    let future = FutureInput::validate(&heap, slot, &output).unwrap();
    let cancel = CancellationToken::default();
    for cancel_before_commit in [false, true] {
        let result = runtime.admit_script(
            &mut heap,
            future.clone(),
            ScriptAdmission {
                scope: &scope,
                output: &output,
                cancel: &cancel,
                site: None,
            },
            |_, _| {
                if cancel_before_commit {
                    cancel.cancel();
                    Ok(())
                } else {
                    Err(Fault::AllocationFailure)
                }
            },
        );
        assert!(matches!(
            (result, cancel_before_commit),
            (Err(Fault::AllocationFailure), false) | (Err(Fault::Cancelled), true)
        ));
        assert!(heap.pending_future(slot).is_some());
        assert!(runtime.tasks.is_empty());
        assert_eq!(runtime.ready.active_count(), 0);
        assert!(!runtime.ready.has_ready());
    }
    runtime.ready.close();
    assert!(matches!(
        runtime.admit_script::<()>(
            &mut heap,
            future,
            ScriptAdmission {
                scope: &scope,
                output: &output,
                cancel: &CancellationToken::default(),
                site: None
            },
            |_, _| { panic!("a closed dispatcher must not prepare a result") }
        ),
        Ok(Err(SpawnError::DispatchUnavailable))
    ));
    assert!(heap.pending_future(slot).is_some());
}

impl Vm {
    pub(crate) fn start_script_task(
        &mut self,
        scope: &TaskScope,
        future: &TypedRoot,
    ) -> Result<TypedRoot, Fault> {
        let runtime = self.tasks.as_mut().ok_or(Fault::InvalidEntry)?;
        runtime.validate_scope(scope)?;
        let output = future_output(future.ty()).ok_or(Fault::InvalidEntry)?;
        let slot = self.heap.root_slot(future.root())?;
        let future = FutureInput::validate(&self.heap, slot, output)?;
        let cancel = CancellationToken::default();
        let refs = usize::from(SlotBank::for_value(output) == SlotBank::Ref);
        let upcoming = self.heap.upcoming_tail_bytes(refs, 0)?;
        // SAFETY: this test helper runs at an idle actor boundary. The input
        // Future and all other live values have registered external roots.
        unsafe { poll_heap(&mut self.heap, &[], upcoming) }?;
        runtime
            .admit_script(
                &mut self.heap,
                future,
                ScriptAdmission {
                    scope: &scope.capability(),
                    output,
                    cancel: &cancel,
                    site: None,
                },
                |heap, task| {
                    // SAFETY: the prepared task remains live in this heap.
                    Ok(TypedRoot {
                        ty: task_type(output.clone()),
                        root: unsafe { heap.root(task) }?,
                    })
                },
            )?
            .map_err(|error| match error {
                SpawnError::ScopeClosed => Fault::Cancelled,
                _ => Fault::AllocationFailure,
            })
    }
}
