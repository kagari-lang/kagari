//! Separate checked Native contracts for the two fake I/O services.
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_runtime::compact::{
    Engine, FutureRoot, HostPackage, NativeCtx, NativeFault, NativeFn, Parameter, PendingNative,
    ScalarCompletion, typed,
};
use kagari_stdlib::portable;
use kagari_types::declaration::{FnSignatureCore, Param};

use super::HostResult;

pub struct Request {
    pub service: &'static str,
    pub input: i32,
    pub completion: ScalarCompletion<i32>,
    pub cancellation: CancellationToken,
}

#[derive(Clone, Default)]
pub struct FakeIo(Arc<Mutex<VecDeque<Request>>>);

thread_local! {
    static ACTIVE: RefCell<Option<FakeIo>> = const { RefCell::new(None) };
}

struct Rpc;

impl NativeFn for Rpc {
    type Args = (i32,);
    type Output = PendingNative<i32>;

    fn call(cx: &mut NativeCtx<'_, '_>, (input,): (i32,)) -> Result<Self::Output, NativeFault> {
        request(cx, "demo::rpc", input)
    }
}

struct Database;

impl NativeFn for Database {
    type Args = (i32,);
    type Output = PendingNative<i32>;

    fn call(cx: &mut NativeCtx<'_, '_>, (input,): (i32,)) -> Result<Self::Output, NativeFault> {
        request(cx, "demo::database", input)
    }
}

fn request(
    cx: &mut NativeCtx<'_, '_>,
    service: &'static str,
    input: i32,
) -> Result<PendingNative<i32>, NativeFault> {
    let io = ACTIVE.with_borrow(|slot| slot.as_ref().expect("active fake I/O host").clone());
    cx.pending_scalar(move |completion, cancellation| {
        io.0.lock().unwrap().push_back(Request {
            service,
            input,
            completion,
            cancellation,
        });
    })
}

impl FakeIo {
    /// The demo supplies actor-local fake I/O while each drive enters Native code.
    pub fn drive<T>(&self, run: impl FnOnce() -> T) -> T {
        let _active = ActiveIo::enter(self.clone());
        run()
    }

    pub fn take_request(&self) -> Option<Request> {
        self.0.lock().unwrap().pop_front()
    }
}

struct ActiveIo(Option<FakeIo>);

impl ActiveIo {
    fn enter(io: FakeIo) -> Self {
        Self(ACTIVE.replace(Some(io)))
    }
}

impl Drop for ActiveIo {
    fn drop(&mut self) {
        ACTIVE.replace(self.0.take());
    }
}

pub fn contracts() -> [ExecutableModule; 2] {
    ["rpc", "database"].map(|part| {
        let identity = ModuleIdentity::new("demo", [part]).unwrap();
        let declaration = binding_id(&identity, "request").unwrap();
        ExecutableModule {
            identity,
            native_declarations: vec![NativeDeclaration {
                function: FnDecl {
                    signature: FnSignatureCore {
                        name: "request".into(),
                        params: vec![Param {
                            name: "input".into(),
                            ty: i32::ty(),
                            mutable: false,
                        }],
                        generic_params: vec![],
                        bounds: vec![],
                        return_type: FutureRoot::<i32>::ty(),
                    },
                    implementation: CallableImplementation::Native(declaration.clone()),
                    method_policy: Default::default(),
                    host_policy: None,
                },
                declaration,
                concrete_result: None,
                callable_requirements: vec![],
            }],
            native_storage: vec![],
            host_schemas: vec![],
            host_fields: vec![],
        }
    })
}

pub fn engine(cancel: &CancellationToken) -> HostResult<Engine> {
    let contracts = contracts();
    let [rpc, db] = contracts
        .each_ref()
        .map(|module| &module.native_declarations[0].declaration);
    let providers = portable::installation(Default::default(), cancel)?;
    let (engine, ()) =
        HostPackage::install_with_providers(providers, &contracts, cancel, |host| {
            host.bind_native(rpc, typed::<Rpc>())?;
            host.bind_native(db, typed::<Database>())
        })?;
    Ok(engine)
}
