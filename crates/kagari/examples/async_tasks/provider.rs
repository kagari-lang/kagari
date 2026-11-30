//! Deterministic fake IO. Only the host driver performs script conversion/execution.
use kagari_runtime::native::{
    adapter::Async, binding::NativeResult, builder::ModuleBuilder, catalog::DeclarationCatalog,
    completion::Completion, declarations::FunctionDecl, future::NativeStart, module::NativeModule,
    types::Type,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

pub struct Request {
    pub service: &'static str,
    pub input: i32,
    pub completion: Completion<i32>,
}

#[derive(Clone, Default)]
pub struct FakeIo {
    requests: Arc<Mutex<VecDeque<Request>>>,
    started: Arc<AtomicUsize>,
    cancelled: Arc<AtomicUsize>,
}

impl FakeIo {
    // Used by the compiler-free consumer, which shares this file with the emitter.
    #[allow(dead_code)]
    pub fn module(
        &self,
        service: &'static str,
        declarations: &DeclarationCatalog,
    ) -> NativeResult<NativeModule> {
        let mut module = ModuleBuilder::new(service, declarations)?;
        let future = module.declarations().future_type()?.apply([Type::i32()])?;
        let request = module.define_function(
            FunctionDecl::new("request")
                .parameter("input", Type::i32())
                .returns(future),
        )?;
        module.bind::<Async<(i32,)>, i32>(request, self.request(service))?;
        module.finish()
    }

    pub fn request(
        &self,
        service: &'static str,
    ) -> impl Fn((i32,), Completion<i32>) -> NativeResult<NativeStart<i32>> + use<> {
        let io = self.clone();
        move |(input,), completion| {
            io.started.fetch_add(1, Ordering::SeqCst);
            io.requests.lock().unwrap().push_back(Request {
                service,
                input,
                completion,
            });
            let cancelled = io.cancelled.clone();
            Ok(NativeStart::cancellable(move || {
                cancelled.fetch_add(1, Ordering::SeqCst);
            }))
        }
    }

    pub fn take_request(&self) -> Option<Request> {
        self.requests.lock().unwrap().pop_front()
    }

    pub fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    pub fn cancelled(&self) -> usize {
        self.cancelled.load(Ordering::SeqCst)
    }
}
