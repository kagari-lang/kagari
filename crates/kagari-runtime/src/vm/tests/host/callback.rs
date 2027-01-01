use std::{slice, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{wire, word::Opcode};
use kagari_derive::HostType;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[cfg(feature = "gc-stress")]
use crate::compact::gc_stress::Schedule;
use crate::{
    api::compact_fixture::{compile_fixture, stripped_product},
    code::{Bindings, Published},
    compact::{
        CallbackRoot, ConversionLimits, ConversionStage, HostPackage, HostRoot, NativeCtx,
        NativeFault, Runtime, RuntimeLimits, SharedProgram,
    },
    error::RuntimeErrorKind,
    heap::GcHeap,
    host::{HostFault, HostType},
    native::{
        bundled::CompactProviders,
        provider::{Callback, Context, IntoCallback, ProviderIndex},
    },
    vm::{
        ActorData, Argument, CallFrame, Execution, Fault, Vm,
        host::RETENTION_VISITS,
        scratch::Scratch,
        tests::{assert_idle, core_native, function},
    },
};

use super::AuthoredHost;

type Handler = CallbackRoot<(String,), String>;

#[derive(HostType)]
struct Player {
    hp: i32,
}

fn prepare<A>(callback: impl IntoCallback<Context, A>) -> Callback {
    callback.prepare(&ProviderIndex::default()).unwrap()
}

fn fixture(cancel: &CancellationToken) -> (AuthoredHost, ExecutableModule, Callback) {
    let file = SourceFile::new(
        "retained-callback.kgr",
        include_str!("../../../../tests/fixtures/providers/retained-callback.kgr"),
    );
    let mut provider = AuthoredHost::provider(file.module_identity().clone());
    let id = binding_id(&provider.identity, "register").unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let string = Ty::builtin(BuiltinType::String);
    let function = Ty::new(TyKind::Function {
        params: vec![string.clone()],
        result: Box::new(string),
    });
    let params = [
        ("first", int.clone()),
        ("callback", function),
        ("last", int),
    ]
    .into_iter()
    .map(|(name, ty)| Param {
        name: name.into(),
        ty,
        mutable: false,
    })
    .collect();
    provider.native_declarations.push(NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: "register".into(),
                params,
                return_type: Ty::builtin(BuiltinType::Unit),
                generic_params: vec![],
                bounds: vec![],
            },
            implementation: CallableImplementation::Native(id),
            method_policy: Default::default(),
            host_policy: None,
        },
        callable_requirements: vec![],
        concrete_result: None,
    });
    let callback = prepare(
        |cx: &mut NativeCtx<'_, '_>, first: i32, handler: Handler, last: i32| {
            assert_eq!((first, last), (7, 11));
            cx.actor_data_mut::<Vec<Handler>>()?.push(handler);
            Ok::<_, NativeFault>(())
        },
    );
    let draft = compile_fixture(file, Some(&provider), &[], cancel);
    let authored = AuthoredHost::new(wire::encode(&draft, cancel).unwrap(), &provider);
    (authored, provider, callback)
}

fn program() -> SharedProgram {
    let cancel = CancellationToken::default();
    let (authored, provider, callback) = fixture(&cancel);
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            package.bind_sdk_host_fields(provider.host_fields[0].owner(), Player::host_fields())?;
            package.bind_callback(&provider.native_declarations[0].declaration, callback)
        },
    )
    .unwrap();
    let draft = wire::decode(&authored.bytes, &cancel).unwrap();
    engine
        .link(stripped_product(draft, &cancel), &cancel)
        .unwrap()
        .into_shared()
}

#[test]
fn callback_root_argument_rejects_a_scoped_edge_after_closure_construction() {
    let cancel = CancellationToken::default();
    let (authored, provider, callback) = fixture(&cancel);
    let mut native = core_native(&cancel);
    native
        .bind_operation(
            provider.native_declarations[0].clone(),
            callback.into_operation(),
        )
        .unwrap();

    let (host, schema) = authored.install(|_| {}, |_, _| {});
    let verified = authored.verify(&cancel);
    let identity = function(&verified, "install").1;
    let linked = Published::link_with_bindings(
        verified,
        Bindings {
            host: Some(host),
            native: Some(Arc::new(native)),
        },
        &cancel,
    )
    .unwrap();
    let entry = linked.function_ref(&identity).unwrap();
    let body = linked.revision.function(entry).unwrap();
    let mut vm = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    vm.actor_data = ActorData::new(Vec::<Handler>::new());
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let durable = vm.host_root(handle, schema.ty()).unwrap();
    let args = [Argument::Ref(&durable)];
    vm.host
        .as_mut()
        .unwrap()
        .scope_host(&schema, &mut 3_i32, |access, loan| {
            let handle = access.admit_scoped(&loan, schema.ty()).unwrap();
            let slot = vm.heap.alloc_host_handle(handle).unwrap();
            // SAFETY: protect the fresh proxy across closure construction and any collection.
            let scoped = unsafe { vm.heap.root(slot) }.unwrap();
            let mut staged = None;
            let mut inject = |heap: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
                if op != Opcode::CallNative {
                    return;
                }
                let base = body.record(frame.pc).a() as usize;
                let closure = scratch.refs[frame.ref_base as usize + base];
                let proxy = heap.root_slot(&scoped).unwrap();
                // SAFETY: the outgoing window roots the constructed closure. Both
                // same-actor proxies are rooted; only the staged capture changes.
                unsafe {
                    assert!(heap.callable(closure).is_some());
                    assert_eq!(
                        heap.refs(closure).unwrap(),
                        &[heap.root_slot(durable.root()).unwrap()]
                    );
                    heap.set_ref(closure, 0, proxy).unwrap();
                }
                staged = Some((closure, proxy));
                RETENTION_VISITS.set(Some(Vec::new()));
            };
            let mut scratch = Scratch::default();
            let result = Execution {
                actor_data: &mut vm.actor_data,
                conversion_limits: Default::default(),
                native: None,
                observation: None,
                tasks: None,
                image: &linked.revision,
                scratch: &mut scratch,
                heap: &mut vm.heap,
                statics: &mut vm.statics,
                limits: vm.limits,
                cancel: &cancel,
                host: Some(access),
                #[cfg(feature = "debugger")]
                debugger: None,
                before_instruction: Some(&mut inject),
            }
            .run(entry, &args);
            let visits = RETENTION_VISITS
                .take()
                .expect("reached native argument staging");
            let (closure, proxy) = staged.unwrap();
            assert_eq!(visits, [(closure, false), (proxy, false)]);
            let Err(error) = result else {
                panic!("the staged loan escaped")
            };
            assert!(matches!(
                error.fault,
                Fault::Host(HostFault::ScopedRetention)
            ));
            assert_eq!(
                body.instruction(error.location.unwrap().pc).opcode(),
                Opcode::CallNative
            );
            assert_idle(&scratch);
        })
        .unwrap();
    assert!(vm.actor_data.get::<Vec<Handler>>().unwrap().is_empty());
    vm.run(entry, &args, &cancel).unwrap();
    assert_eq!(vm.actor_data.get::<Vec<Handler>>().unwrap().len(), 1);
}

#[test]
fn callback_root_keeps_a_durable_capture_but_never_a_scoped_loan() {
    let program = program();
    let mut actor = program.runtime_with_data(RuntimeLimits::default(), Vec::<Handler>::new());
    let install = program
        .bind_scoped_from_signature::<Player, (), ()>("install")
        .unwrap();
    let mut lent = Player { hp: 3 };
    let error = actor.scope_host(&install, &mut lent, ()).unwrap_err();
    assert!(matches!(
        error.fault,
        Fault::Host(HostFault::ScopedRetention)
    ));
    assert_eq!(lent.hp, 4);
    assert!(actor.actor_data::<Vec<Handler>>().unwrap().is_empty());

    let install = program.bind::<(HostRoot<Player>,), ()>("install").unwrap();
    let reg = actor.register_host(Player { hp: 10 }).unwrap();
    let proxy = actor.root_host(&reg).unwrap();
    actor.call(install, (&proxy,)).unwrap();
    drop(proxy);
    let handler = actor.actor_data::<Vec<Handler>>().unwrap()[0].clone();
    actor.collect_idle().unwrap();
    let mut peer = program
        .runtime(RuntimeLimits::default())
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 0,
            ..Default::default()
        });
    let call = |actor: &mut Runtime| actor.call_callback(&handler, ("abc".into(),));
    assert_eq!(
        call(&mut peer).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let error = actor
        .call_callback_with_cancel(&handler, ("abc".into(),), &cancelled)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    actor.arm_watchdog().expire();
    assert_eq!(
        call(&mut actor).unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    let mut actor = actor.with_conversion_limits(ConversionLimits {
        max_string_bytes: 2,
        ..Default::default()
    });
    assert_eq!(
        call(&mut actor).unwrap_err().conversion_stage(),
        Some(ConversionStage::Input { index: 0 })
    );
    assert_eq!(actor.read_host(&reg, |p| p.hp).unwrap(), 11);
    let mut actor = actor.with_conversion_limits(ConversionLimits::default());
    #[cfg(feature = "gc-stress")]
    actor.set_gc_stress(Schedule::Every(1.try_into().unwrap()));
    let text = "a".repeat(1024);
    assert_eq!(
        actor.call_callback(&handler, (text.clone(),)).unwrap(),
        text
    );
    #[cfg(feature = "gc-stress")]
    assert!(actor.gc_stress_statistics().unwrap().completed > 0);
    assert_eq!(actor.read_host(&reg, |p| p.hp).unwrap(), 13);
    actor.remove_host(&reg).unwrap();
    assert!(matches!(
        call(&mut actor).unwrap_err().fault,
        Fault::Host(HostFault::StaleHandle)
    ));
    drop(actor);
    assert_eq!(
        call(&mut peer).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
}
