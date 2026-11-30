//! Source factories, nested awaits and owned iteration across real native waits.
use super::native_program;
use crate::{
    engine::{EngineConfig, KagariEngine, builder::KagariEngineBuilder},
    program::Compilation,
    runtime::Runtime,
    test_support::standard::standard_library,
};
use kagari_runtime::execution::owned::DriveResult;

// Shared with the source-free standalone consumer; it uses these parent imports.
#[path = "../../../../tests/support/async_fixture.rs"]
mod fixture;

use fixture::{Fixture, slice};
use kagari_runtime::{session::owned::OwnedExecution, value::carriers::RootedValue};

use std::num::NonZeroUsize;

mod blocks;
mod factories;
mod group_boundaries;
mod groups;
mod iteration;
mod retention;
mod scheduler;

mod tasks;

mod static_values;

mod task_waiters;

mod task_handlers;

mod lifecycle;

mod diagnostics;

mod debugger;

mod conversion;

impl Fixture {
    fn invoke(&mut self, entry: &str, arguments: &[RootedValue]) -> RootedValue {
        self.call(entry, arguments).unwrap()
    }

    fn call(
        &mut self,
        entry: &str,
        arguments: &[RootedValue],
    ) -> kagari_runtime::native::binding::NativeResult<RootedValue> {
        if arguments.is_empty() {
            return self
                .runtime
                .execute(&self.module, entry, arguments, &Default::default())
                .map(|report| report.return_value);
        }
        let owner = self.runtime.start(
            &self.runtime.select_program(&self.module).unwrap(),
            entry,
            arguments,
            Default::default(),
        )?;
        for _ in 0..1000 {
            match self.runtime.drive(&owner, slice())? {
                DriveResult::Complete(result) => return result,
                DriveResult::Runnable => {}
                DriveResult::Waiting => panic!("synchronous entry waited"),
            }
        }
        panic!("bounded ordinary call");
    }

    fn start_future(&mut self, future: &RootedValue) -> OwnedExecution {
        self.runtime
            .start_future(future, Default::default())
            .unwrap()
    }

    /* stdlib test support paused (NC01-NC06).
    fn run_future(&mut self, future: &RootedValue) -> RootedValue {
            let execution = self.start_future(future);
            self.complete(&execution)
        } */

    fn complete(&mut self, owner: &OwnedExecution) -> RootedValue {
        for _ in 0..1000 {
            match self
                .runtime
                .drive(owner, NonZeroUsize::new(1).unwrap())
                .unwrap()
            {
                DriveResult::Runnable => {
                    self.runtime.collect_garbage().unwrap();
                }
                DriveResult::Complete(value) => return value.unwrap(),
                DriveResult::Waiting => panic!("unexpected native wait"),
            }
        }
        panic!("bounded completion");
    }
}
