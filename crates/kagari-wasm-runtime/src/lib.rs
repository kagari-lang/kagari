//! Compiler-free guest. The enclosing Store owns the single actor, dispatch
//! directory and memory. No pointer returned here outlives the next upload.
#![cfg(target_arch = "wasm32")]

#[cfg(feature = "test-host")]
mod evidence;
#[cfg(feature = "test-host")]
mod loan;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
#[cfg(not(feature = "test-host"))]
use kagari_runtime::compact::TypedFunc;
#[cfg(feature = "gc-stress")]
use kagari_runtime::compact::gc_stress::Schedule;
use kagari_runtime::{
    compact::{CompactProviders, ExecutionError, Runtime},
    error::RuntimeErrorKind,
};
use std::cell::RefCell;
#[cfg(feature = "gc-stress")]
use std::num::NonZeroU64;

// The packer and guest share a build script. A digest authenticates the
// supplied bytes but cannot tell whether an older guest understands them.
#[unsafe(link_section = "kagari.build")]
#[used]
static BUILD: [u8; 64] = *env!("KAGARI_WASM_BUILD_CONTRACT")
    .as_bytes()
    .first_chunk()
    .unwrap();

// Admission reads the policy marker before any guest initialization.
#[unsafe(link_section = "kagari.abi")]
#[used]
static POLICY: [u8; 2] = [1, EXECUTION_CANCELLATION as u8];

#[link(wasm_import_module = "driver")]
unsafe extern "C" {
    fn select(wire: u32) -> u32;

    fn enter(slot: u32, ctx: u32, args: u32, out: u32) -> i32;
}

fn lookup(_: u32, _: u64, wire: u32) -> u32 {
    // SAFETY: this fixed actor uses only its original defining image.
    unsafe { select(wire) }
}

unsafe fn invoke(_: u32, slot: u32, ctx: u32, args: u32, out: u32) -> i32 {
    // SAFETY: the trusted loader installed the selected fixed wrapper.
    unsafe { enter(slot, ctx, args, out) }
}

struct Actor {
    vm: Runtime,
    #[cfg(feature = "test-host")]
    root: loan::Root,
    #[cfg(feature = "test-host")]
    run: loan::Run,
    #[cfg(not(feature = "test-host"))]
    run: Option<TypedFunc<(i32,), i32>>,
}

thread_local! {
    static ACTOR:RefCell<Option<Actor>>=const{RefCell::new(None)};
    static INPUT:RefCell<Vec<u8>>=const{RefCell::new(Vec::new())};
    static ACTIVE:RefCell<CancellationToken>=RefCell::new(CancellationToken::default());
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_upload(size: u32) -> *mut u8 {
    INPUT.with_borrow_mut(|buf| {
        buf.resize(size as usize, 0);
        buf.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_load(limit: u32) -> i32 {
    if ACTOR.with_borrow(Option::is_some) {
        return 1;
    }
    let cancel = CancellationToken::default();
    let Ok(artifact) = INPUT.with_borrow(|bytes| CompactArtifact::from_bytes(bytes, &cancel))
    else {
        return 2;
    };
    let Ok(core) = CompactProviders::core(&cancel) else {
        return 3;
    };
    #[cfg(feature = "test-host")]
    let mut actor = match loan::link(core, artifact.into_parts().0, &cancel) {
        Ok(a) => a,
        Err(code) => return code,
    };
    #[cfg(not(feature = "test-host"))]
    let mut actor = {
        let Ok(program) = core.into_engine().link(artifact.into_parts().0, &cancel) else {
            return 4;
        };
        let run = program.bind::<(i32,), i32>("run").ok();
        Actor {
            vm: program.runtime(Default::default()),
            run,
        }
    };
    let vm = &mut actor.vm;
    // SAFETY: the enclosing loader binds only digest-matched producer
    // outputs in this Store and discards the Store on engine failure.
    unsafe { vm.install_wasm(0, limit, lookup, invoke) };
    #[cfg(feature = "gc-stress")]
    vm.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    ACTOR.set(Some(actor));
    INPUT.set(Vec::new());
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_cancel() {
    ACTIVE.with_borrow(CancellationToken::cancel);
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_run(arg: i32) -> u64 {
    let cancel = CancellationToken::default();
    ACTIVE.set(cancel.clone());
    ACTOR.with_borrow_mut(|actor| {
        let actor = actor.as_mut().expect("installed actor");
        #[cfg(feature = "test-host")]
        let args = (&actor.root, arg);
        #[cfg(not(feature = "test-host"))]
        let args = (arg,);
        #[cfg(not(feature = "test-host"))]
        let Some(run) = actor.run else {
            return 6 << 32;
        };
        #[cfg(feature = "test-host")]
        let run = actor.run;
        match actor.vm.call_with_cancel(run, args, &cancel) {
            Ok(n) => u64::from(n as u32),
            Err(e) => fault(e),
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_main() -> u64 {
    let cancel = CancellationToken::default();
    ACTIVE.set(cancel.clone());
    ACTOR.with_borrow_mut(|actor| {
        let actor = actor.as_mut().expect("installed actor");
        match actor.vm.run_entry_with_cancel(&cancel) {
            Ok(value) if value.scalar::<()>().is_some() => 0,
            Ok(value) => value
                .scalar::<i32>()
                .map_or(7 << 32, |n| u64::from(n as u32)),
            Err(e) => fault(e),
        }
    })
}

fn fault(e: ExecutionError) -> u64 {
    let tag: u64 = match e.kind() {
        RuntimeErrorKind::Cancelled => 1,
        RuntimeErrorKind::ScriptTrap => 2,
        RuntimeErrorKind::StackOverflow => 3,
        RuntimeErrorKind::IndexOutOfBounds => 4,
        _ => 5,
    };
    (tag << 32)
        | e.location()
            .map_or(u32::MAX as u64, |at| at.word_pc() as u64)
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_counts() -> u64 {
    ACTOR.with_borrow(|a| {
        let (wasm, vm) = a.as_ref().unwrap().vm.wasm_entries();
        (wasm << 32) | u64::from(vm as u32)
    })
}

#[cfg(feature = "gc-stress")]
#[unsafe(no_mangle)]
pub extern "C" fn kagari_collections() -> u64 {
    ACTOR.with_borrow_mut(|a| {
        let vm = &mut a.as_mut().unwrap().vm;
        vm.collect_idle().unwrap();
        vm.gc_stress_statistics().unwrap().completed
    })
}
