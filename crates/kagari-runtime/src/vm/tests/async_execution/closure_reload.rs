use super::{
    Argument, CancellationToken, DriveStatus, OptLevel, Published, RuntimeLimits, SharedProgram,
    TypedRoot, Value, Vm, assert_scalar_outcome, compile, patch, run_root, sources,
};
use crate::{
    code::Bindings,
    compact::jit::{JitMode, JitPreparation, JitPreparationConfig, JitPreparationError},
    vm::{Location, tests::core_native},
};
use kagari_exec::{
    abi::{native::NativeCodeOwner, native_call::JIT_STATUS_OK},
    jit::{
        Assumption, CallTarget, JitBanks, JitBody, JitEntry, JitEntryFn, JitImage,
        JitInstruction::{Copy, CopyRoot, Dispatch},
        JitSlot, JitTargets, JitVmCtx, ScalarTerminator,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{
    cell::Cell,
    ptr,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

const URI: &str = "compact-kernel-async-closure-reload.kgr";
const SOURCE: &str =
    include_str!("../../../../tests/fixtures/compact-kernel-async-closure-reload.kgr");
const WAIT: Duration = Duration::from_secs(10);

struct Batch {
    tag: u16,
    resume: mpsc::Sender<()>,
    retired: mpsc::Receiver<()>,
}

#[derive(Debug)]
struct Code(mpsc::Sender<()>);

impl NativeCodeOwner for Code {}

impl Drop for Code {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

struct Compiler(Option<mpsc::Sender<Batch>>);

unsafe extern "C" fn first<const PC: usize>(
    ctx: *mut JitVmCtx,
    args: *const u64,
    out: *mut u64,
) -> i32 {
    // SAFETY: a single ReturnScalar at its verified terminal takes ingress word zero.
    unsafe {
        out.write(args.read());
        (*ctx).return_pc = PC;
    }
    JIT_STATUS_OK
}

// SAFETY: the only accepted closures perform dead root copies and return
// scalar ingress zero, with no call or effect. The delayed consumer has
// one dynamic call whose target is resolved by the ordinary Runtime path.
unsafe impl JitPreparation for Compiler {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let (notice, retired) = mpsc::channel();
        let mut entries = (0..bodies.len()).map(|_| None).collect::<Vec<_>>();
        for (index, body) in bodies.iter().take(targets.end()).enumerate() {
            let Some(body) = body else { continue };
            let [block] = body.blocks.as_slice() else {
                continue;
            };
            let ScalarTerminator::Return {
                pc,
                value: JitSlot::Scalar(result),
            } = block.terminator
            else {
                continue;
            };
            if let Some(events) = &self.0 {
                let [
                    CopyRoot { dst: 2, src: 1 },
                    Copy { dst: 3, src: 0 },
                    Dispatch(dispatch),
                ] = block.instructions.as_slice()
                else {
                    panic!("missing dynamic call")
                };
                assert_eq!((pc, result, body.ref_count, body.param_count), (5, 4, 1, 1));
                assert_eq!(dispatch.call.pc, 3);
                let args = dispatch.call.args.scalars;
                assert_eq!((args.base, args.count), (3, 1));
                assert_eq!(dispatch.call.target, CallTarget::Closure(2));
                let [arm] = dispatch.arms.as_ref() else {
                    panic!("expected one guarded target")
                };
                let tag = arm.captures.unwrap().dispatch_tag;
                let (resume, gate) = mpsc::channel();
                events
                    .send(Batch {
                        tag,
                        resume,
                        retired,
                    })
                    .unwrap();
                gate.recv_timeout(WAIT).unwrap();
                // SAFETY: both paths replay the ordinary callback. The prediction
                // consumes a binding without calling a private definition.
                entries[index] = Some(unsafe {
                    JitEntry::new(replay::<false>, 16384, 0)
                        .with_current(replay::<true>, 16384, 0, false)
                        .with_assumptions(Box::new([Assumption::Binding(arm.target as u32)]))
                });
                break;
            }
            if body.param_count != 2 || body.group_result.is_some() {
                continue;
            }
            let entry: JitEntryFn =
                match (body.ref_count, block.instructions.as_slice(), pc, result) {
                    (0, [Copy { dst: 2, src: 0 }], 2, 2) => first::<2>,
                    (
                        1,
                        [
                            CopyRoot { dst: 3, src: 2 },
                            CopyRoot { dst: 4, src: 3 },
                            Copy { dst: 5, src: 0 },
                        ],
                        5,
                        5,
                    ) => first::<5>,
                    _ => continue,
                };
            // SAFETY: exact return value, return PC and input banks checked above.
            entries[index] = Some(unsafe { JitEntry::new(entry, 16384, 0) });
        }
        // SAFETY: all admitted functions are statically linked and preserve wire order.
        Ok(unsafe { JitImage::new(entries, Arc::new(Code(notice))) })
    }
}

thread_local! {
    static PREDICTED: Cell<Option<bool>> = const { Cell::new(None) };
}

unsafe extern "C" fn replay<const CURRENT: bool>(
    ctx: *mut JitVmCtx,
    args: *const u64,
    out: *mut u64,
) -> i32 {
    PREDICTED.set(Some(CURRENT));
    // SAFETY: copy the verified receiver from root zero into local one,
    // stage the verified scalar at word three before handing control to Runtime.
    unsafe {
        let ctx = &mut *ctx;
        let roots = (*ctx.runtime.cast::<JitBanks>()).roots;
        roots.add(1).write(roots.read());
        (*ctx.runtime.cast::<JitBanks>())
            .scalars
            .add(3)
            .write(args.read());
        let status = (ctx.call)(ctx.runtime, 3, ptr::null(), out);
        if status == JIT_STATUS_OK {
            ctx.return_pc = 5;
        }
        status
    }
}

fn setup(
    events: Option<mpsc::Sender<Batch>>,
    cancel: &CancellationToken,
) -> (Arc<SharedProgram>, Vm) {
    let mode = if events.is_some() {
        JitMode::Tiered
    } else {
        JitMode::Eager
    };
    let config = JitPreparationConfig::new(mode, Arc::new(Compiler(events)), false);
    let first = Published::link_initial(
        compile(URI, SOURCE, OptLevel::None, cancel),
        Bindings {
            native: Some(Arc::new(core_native(cancel))),
            ..Bindings::default()
        },
        &config,
        cancel,
    )
    .unwrap();
    let shared = Arc::new(SharedProgram::new(first));
    let vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    (shared, vm)
}

fn publish(shared: &SharedProgram, before: &str, after: &str, cancel: &CancellationToken) {
    let next = patch::edit_with(&shared.committed(), URI, before, after, cancel, |file| {
        sources(file, cancel)
    });
    shared.publish(next).unwrap();
}

fn make(vm: &mut Vm, shared: &SharedProgram, seed: u64, cancel: &CancellationToken) -> TypedRoot {
    let make = shared.bind_export("make").unwrap().0;
    run_root(vm, &make, &[Argument::Scalar(seed)], cancel)
}

fn tag(vm: &Vm, closure: &TypedRoot) -> u16 {
    let receiver = vm.heap.root_slot(closure.root()).unwrap();
    // SAFETY: the typed root keeps this closure in the actor's heap.
    unsafe { vm.heap.layout_tag(receiver) }.unwrap()
}

fn invoke(
    vm: &mut Vm,
    shared: &SharedProgram,
    closure: &TypedRoot,
    expected: u64,
    cancel: &CancellationToken,
) {
    let call = shared.bind_export("invoke").unwrap().0;
    let args = [Argument::Ref(closure), Argument::Scalar(3)];
    assert!(matches!(vm.run_named(&call,&args,cancel),Ok(Value::Scalar(n)) if n==expected));
}

fn compile_consumer(shared: &SharedProgram, batches: &mpsc::Receiver<Batch>) -> Batch {
    {
        // Sample only the consumer.
        let (call, image) = shared.bind_export("invoke").unwrap();
        let body = image.function(image.resolve_named(&call).unwrap()).unwrap();
        let backend = image.compiled.backend().unwrap();
        let mut view = None;
        backend.refresh(&mut view);
        let input = view
            .as_ref()
            .unwrap()
            .lookup(body.native_index().unwrap().index(), None)
            .unwrap();
        for _ in 0..128 {
            backend.sample_body(input, None, false);
        }
    }
    batches.recv_timeout(WAIT).unwrap()
}

#[test]
fn a_published_guard_loses_its_prediction_when_only_the_factory_changes() {
    let cancel = CancellationToken::default();
    let (events, batches) = mpsc::channel();
    let (shared, mut vm) = setup(Some(events), &cancel);
    let _pressure = shared.committed().exhaust_closure_tags();
    let old = make(&mut vm, &shared, 17, &cancel);
    let original = tag(&vm, &old);
    let queued = compile_consumer(&shared, &batches);
    assert_eq!(queued.tag, original);
    queued.resume.send(()).unwrap();
    let deadline = Instant::now() + WAIT;
    while shared.snapshot().compiled.stats().unwrap().entries == 0 {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let identity = || {
        let (call, image) = shared.bind_export("invoke").unwrap();
        image
            .code
            .ordinary(image.resolve_named(&call).unwrap())
            .unwrap()
            .id()
    };
    invoke(&mut vm, &shared, &old, 17, &cancel);
    assert_eq!(PREDICTED.take(), Some(true));
    let before = identity();
    let second = SOURCE.replace("|delta: i32| seed", "|delta: i32| seed + 1");
    publish(&shared, SOURCE, &second, &cancel);
    assert_eq!(identity(), before);
    assert_eq!(shared.snapshot().compiled.stats().unwrap().entries, 0);
    let entries = vm.jit_entries();
    invoke(&mut vm, &shared, &old, 17, &cancel);
    assert_eq!(PREDICTED.take(), None);
    assert_eq!(vm.jit_entries(), entries);
    queued.retired.recv_timeout(WAIT).unwrap();
    drop(old);
    // SAFETY: the actor is idle with no unregistered roots.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    // Supply another predictor in the new input so the new factory is
    // assigned a tag without having to replace the original consumer.
    let mut third = SOURCE.replace("|delta: i32| seed", "|delta: i32| seed + 2");
    third.push_str(
        &SOURCE[SOURCE.find("pub fn invoke").unwrap()..SOURCE.find("pub async").unwrap()]
            .replace("invoke", "other"),
    );
    publish(&shared, &second, &third, &cancel);
    assert_eq!(identity(), before);
    let new = make(&mut vm, &shared, 29, &cancel);
    assert_eq!(tag(&vm, &new), original);
    invoke(&mut vm, &shared, &new, 31, &cancel);
    assert_eq!(PREDICTED.take(), None);
    assert_eq!(vm.jit_entries(), entries);
    shared
        .snapshot()
        .compiled
        .backend()
        .unwrap()
        .clear_optional_entries();
    invoke(&mut vm, &shared, &new, 31, &cancel);
    assert_eq!(PREDICTED.take(), None);
}

#[test]
fn competing_selections_release_the_short_tag_after_a_full_collection() {
    let cancel = CancellationToken::default();
    let (shared, mut vm) = setup(None, &cancel);
    let old = make(&mut vm, &shared, 17, &cancel);
    let original = tag(&vm, &old);
    assert_ne!(original, 0);
    let next = SOURCE.replace("callback(delta)", "callback(delta) + 1");
    publish(&shared, SOURCE, &next, &cancel);
    let mixed = make(&mut vm, &shared, 20, &cancel);
    assert_eq!(tag(&vm, &mixed), 0);
    invoke(&mut vm, &shared, &old, 18, &cancel);
    invoke(&mut vm, &shared, &mixed, 21, &cancel);
    let entries = vm.jit_entries();
    shared
        .snapshot()
        .compiled
        .backend()
        .unwrap()
        .clear_optional_entries();
    invoke(&mut vm, &shared, &old, 18, &cancel);
    invoke(&mut vm, &shared, &mixed, 21, &cancel);
    assert_eq!(vm.jit_entries(), entries);
    drop(old);
    // SAFETY: the actor is idle and the surviving closure has an external root.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let fresh = make(&mut vm, &shared, 30, &cancel);
    assert_eq!(tag(&vm, &fresh), original);
    invoke(&mut vm, &shared, &mixed, 21, &cancel);
    invoke(&mut vm, &shared, &fresh, 31, &cancel);
}

#[test]
fn tag_reuse_after_collection_rejects_late_guarded_input() {
    let cancel = CancellationToken::default();
    let (events, batches) = mpsc::channel();
    let (shared, mut vm) = setup(Some(events), &cancel);
    let _pressure = shared.committed().exhaust_closure_tags();
    let old = make(&mut vm, &shared, 17, &cancel);
    let original = tag(&vm, &old);
    assert!((1..u16::MAX).contains(&original));
    let receiver = vm.heap.root_slot(old.root()).unwrap();
    // SAFETY: old keeps this callable resident until the first full collection.
    let lease = unsafe {
        vm.heap
            .generated_target(receiver, vm.view.revision.image_id())
    }
    .unwrap();
    let retired = Arc::downgrade(&lease.body.unit);
    let waiting = compile_consumer(&shared, &batches);
    assert_eq!(waiting.tag, original);

    let replacement = |n| {
        SOURCE
            .replace("|delta: i32| seed", &format!("|delta: i32| seed + {n}"))
            .replace("callback(delta)", &format!("callback(delta) + {n}"))
    };
    let second = replacement(1);
    let third = replacement(2);
    let fourth = replacement(3);
    publish(&shared, SOURCE, &second, &cancel);
    let fallback = make(&mut vm, &shared, 10, &cancel);
    assert_eq!(tag(&vm, &fallback), 0);
    invoke(&mut vm, &shared, &fallback, 12, &cancel);
    drop(old);
    publish(&shared, &second, &third, &cancel);
    let another = make(&mut vm, &shared, 20, &cancel);
    assert_eq!(tag(&vm, &another), 0);
    assert!(retired.upgrade().is_some());
    // SAFETY: the idle actor has only external roots for the two survivors.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(retired.upgrade().is_none());
    publish(&shared, &third, &fourth, &cancel);
    let reused = make(&mut vm, &shared, 30, &cancel);
    assert_eq!(tag(&vm, &reused), original);
    waiting.resume.send(()).unwrap();
    waiting.retired.recv_timeout(WAIT).unwrap();
    let stats = vm.view.revision.compiled.stats().unwrap();
    assert_eq!((stats.entries, stats.first_error), (0, None));
    invoke(&mut vm, &shared, &fallback, 14, &cancel);
    invoke(&mut vm, &shared, &another, 25, &cancel);
    invoke(&mut vm, &shared, &reused, 36, &cancel);
}

#[test]
fn parked_callback_and_new_layout_share_an_ordinal_but_not_a_jit_exclusion() {
    for clear in [false, true] {
        resume_parked_callback(clear);
    }
}

fn resume_parked_callback(clear: bool) {
    let cancel = CancellationToken::default();
    let (shared, mut vm) = setup(None, &cancel);
    let older = SOURCE
        .replace(
            "|delta: i32| seed",
            "|delta: i32| { val retained = item; seed }",
        )
        .replace("callback(delta)", "callback(delta) + 0");
    // Both versions come from sparse edits to the same two functions.
    publish(&shared, SOURCE, &older, &cancel);
    let old = make(&mut vm, &shared, 17, &cancel);
    let inspect = |vm: &Vm, closure: &TypedRoot| {
        let receiver = vm.heap.root_slot(closure.root()).unwrap();
        // SAFETY: closure is externally rooted in this actor.
        unsafe {
            let unit = vm
                .heap
                .generated_target(receiver, vm.view.revision.image_id())
                .unwrap();
            (
                Location::entry(unit.resolved()),
                vm.heap.refs(receiver).unwrap().to_vec(),
                Arc::downgrade(&unit.body.unit),
            )
        }
    };
    let (site, roots, retired) = inspect(&vm, &old);
    let &[item] = roots.as_slice() else {
        panic!("expected one captured Item")
    };
    invoke(&mut vm, &shared, &old, 17, &cancel);
    assert_eq!(vm.jit_entries(), 1);
    let delayed = shared.bind_export("delayed").unwrap().0;
    let (pending, complete) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(
        &mut vm,
        &delayed,
        &[Argument::Ref(&old), Argument::Ref(&pending)],
        &cancel,
    );
    let task = vm.start_task(&future).unwrap();
    drop((pending, future, old));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    publish(&shared, &older, SOURCE, &cancel);
    let new = make(&mut vm, &shared, 29, &cancel);
    let (current, roots, _) = inspect(&vm, &new);
    assert!(roots.is_empty());
    assert_eq!(site.body, current.body);
    assert_ne!(site.image_id, current.image_id);
    vm.set_jit_exclusions(&[&site]).unwrap();
    // SAFETY: only the registered parked frame keeps the old closure reachable.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(marked.is_marked(item)))
    }
    .unwrap();
    invoke(&mut vm, &shared, &new, 29, &cancel);
    assert_eq!(vm.jit_entries(), 2);
    if clear {
        shared
            .snapshot()
            .compiled
            .backend()
            .unwrap()
            .clear_optional_entries();
    }
    assert!(complete.complete(Value::Scalar(3)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert_scalar_outcome(&task, 17);
    assert_eq!(vm.jit_entries(), 2);
    // SAFETY: both drives completed. Only the new closure remains rooted.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(retired.upgrade().is_none());
}
