//! Both services capture the queue selected for this engine.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use kagari::{Completion, Engine, NativeFault, advanced::CancellationToken};

pub struct Request {
    pub service: &'static str,
    pub input: i32,
    pub completion: Completion<i32>,
    pub cancellation: CancellationToken,
}

#[derive(Clone, Default)]
pub struct FakeIo(Arc<Mutex<VecDeque<Request>>>);

impl FakeIo {
    /// Each producer queues a request when its Future is first driven.
    pub fn engine(&self, cancel: &CancellationToken) -> kagari::Result<Engine> {
        let mut builder = Engine::builder();
        for service in ["demo::rpc", "demo::database"] {
            let io = self.clone();
            builder = builder.module(service, |module| {
                module.pending_func(
                    "request",
                    move |completion: Completion<i32>,
                          cancellation: CancellationToken,
                          input: i32|
                          -> Result<(), NativeFault> {
                        io.0.lock().unwrap().push_back(Request {
                            service,
                            input,
                            completion,
                            cancellation,
                        });
                        Ok(())
                    },
                )
            })?;
        }
        builder.build_with_cancel(cancel)
    }

    pub fn take_request(&self) -> Option<Request> {
        self.0.lock().unwrap().pop_front()
    }
}
