mod callback;
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
mod debugger;
mod parking;
mod references;
mod retained;

use std::sync::{Arc, Mutex};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    verify::VerifiedCompactProgram,
    wire,
    word::{Opcode, read::Dispatch},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::SlotBank},
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    code::{Bindings, BodyIndex, LinkError, NamedEntry, PreparedFunc, Published, units::Unit},
    heap::{GcError, arrays::ArrayInit},
    host::{HostBindings, HostBorrow, HostFault, HostFieldBinding, HostSchema},
    vm::{
        Argument, CallFrame, Execution, ExecutionError, Fault, FaultOrigin, Location, RunOutcome,
        RuntimeLimits, TypedRoot, Value, Vm,
        driver::DriveStatus,
        parking::{ParkedChain, ParkedWatch},
        scratch::Scratch,
    },
};

use super::{
    GcSlot, Operands, ResultSlot, SlotType, add_body, assert_idle, core_native, emit, function,
    statics::add_initializer,
};

const URI: &str = "compact-kernel-host.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-host.kgr");
const STORAGE: &str = include_str!("../../../tests/fixtures/compact-kernel-host-storage.kgr");
const RETENTION: &str = include_str!("../../../tests/fixtures/compact-kernel-host-retention.kgr");

struct AuthoredHost {
    bytes: Vec<u8>,
    schema: TypeDeclaration,
    field: HostFieldRef,
}

impl AuthoredHost {
    fn compile(cancel: &CancellationToken) -> Self {
        Self::compile_fixture(URI, SOURCE, None, cancel)
    }

    fn compile_fixture(
        uri: &str,
        source: &str,
        foundation: Option<fn(&ModuleIdentity) -> bool>,
        cancel: &CancellationToken,
    ) -> Self {
        let file = Arc::new(SourceFile::new(uri, source));
        let provider = Self::provider(file.module_identity().clone());
        let bytes = compile_with_host_provider(file, &provider, foundation, cancel);
        Self::new(bytes, &provider)
    }

    fn new(bytes: Vec<u8>, provider: &ExecutableModule) -> Self {
        Self {
            bytes,
            schema: provider.host_schemas[0].clone(),
            field: provider.host_fields[0].clone(),
        }
    }

    fn provider(owner: ModuleIdentity) -> ExecutableModule {
        let declaration = DefinitionId::root(owner.clone())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap();
        let field =
            HostFieldRef::new(declaration.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
        let schema = TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![FieldDef {
                    name: "hp".into(),
                    ty: Ty::builtin(BuiltinType::I32),
                    visibility: Visibility::Public,
                    mutable: true,
                    host_policy: Some(HostFieldPolicy { readable: true }),
                }],
                variants: vec![],
            },
        };
        ExecutableModule {
            identity: owner,
            native_declarations: vec![],
            native_storage: vec![],
            host_schemas: vec![schema],
            host_fields: vec![field],
        }
    }

    fn verify(&self, cancel: &CancellationToken) -> VerifiedCompactProgram {
        let product = wire::decode(&self.bytes, cancel).unwrap();
        VerifiedCompactProgram::new(product, cancel).unwrap()
    }

    fn install(
        &self,
        observe_get: impl Fn(i32) + Send + Sync + 'static,
        observe_prepare: impl Fn(i32, i32) + Send + Sync + 'static,
    ) -> (Arc<HostBindings>, Arc<HostSchema>) {
        let mut bindings = HostBindings::default();
        let schema = bindings.install_type::<i32>(self.schema.clone()).unwrap();
        bindings
            .bind_field(
                &self.field,
                HostFieldBinding::new(move |hp: &i32| {
                    observe_get(*hp);
                    Ok(*hp)
                })
                .with_setter(move |hp, next| {
                    observe_prepare(*hp, next);
                    Ok(move |target: &mut i32| *target = next)
                }),
            )
            .unwrap();
        (Arc::new(bindings), schema)
    }

    fn link<const N: usize>(
        &self,
        names: [&str; N],
        cancel: &CancellationToken,
    ) -> (Vm, [NamedEntry; N], Arc<HostSchema>) {
        let verified = self.verify(cancel);
        let identities = names.map(|name| function(&verified, name).1);
        let (bindings, schema) = self.install(|_| {}, |_, _| {});
        let linked = link_fixture(verified, bindings, cancel);
        let entries = identities.map(|identity| linked.bind_named(&identity).unwrap());
        (
            Vm::dedicated(linked.revision, RuntimeLimits::default()),
            entries,
            schema,
        )
    }
}

fn link_fixture(
    verified: VerifiedCompactProgram,
    bindings: Arc<HostBindings>,
    cancel: &CancellationToken,
) -> Published {
    Published::link_with_bindings(
        verified,
        Bindings {
            host: Some(bindings),
            native: Some(Arc::new(core_native(cancel))),
        },
        cancel,
    )
    .unwrap()
}

fn compile_with_host_provider(
    file: Arc<SourceFile>,
    provider: &ExecutableModule,
    foundation: Option<fn(&ModuleIdentity) -> bool>,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let root = file.id();
    let mut sources = SourceSnapshot::single_file(file);
    if let Some(includes) = foundation {
        sources = include_foundation(sources, cancel).unwrap();
        sources = sources
            .project_modules(
                |file| {
                    let module = file.module_identity();
                    (file.id() == root || includes(module)).then(|| module.clone())
                },
                sources.packages().clone(),
                cancel,
            )
            .unwrap();
    }
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&provider.identity, provider)],
        cancel,
    )
    .unwrap();
    let mir = lower_program(&input, &Default::default()).unwrap();
    let product = compact_emit::emit(&mir, cancel).unwrap();
    wire::encode(&product, cancel).unwrap()
}

#[test]
fn source_free_host_link_distinguishes_missing_adapter_from_wrong_installed_scalar_type() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let mut missing = HostBindings::default();
    missing
        .install_type::<i32>(authored.schema.clone())
        .unwrap();
    assert_eq!(
        Published::link_with_bindings(
            authored.verify(&cancel),
            Bindings::host(Arc::new(missing)),
            &cancel
        )
        .unwrap_err(),
        LinkError::HostField {
            field: authored.field.field().clone(),
            source: HostFault::MissingFieldBinding,
        }
    );

    // This adapter is valid in its own installation and uses the same field ID and
    // scalar bank. Only the exact type recorded in the independently verified file differs.
    let mut wrong = HostBindings::default();
    let mut other_schema = authored.schema.clone();
    other_schema.definition.fields[0].ty = Ty::builtin(BuiltinType::U32);
    wrong.install_type::<u32>(other_schema).unwrap();
    wrong
        .bind_field(
            &authored.field,
            HostFieldBinding::new(|hp: &u32| Ok(*hp))
                .with_setter(|_, next| Ok(move |hp: &mut u32| *hp = next)),
        )
        .unwrap();
    assert_eq!(
        Published::link_with_bindings(
            authored.verify(&cancel),
            Bindings::host(Arc::new(wrong)),
            &cancel
        )
        .unwrap_err(),
        LinkError::HostField {
            field: authored.field.field().clone(),
            source: HostFault::FieldBindingMismatch,
        }
    );
}

#[test]
fn source_free_host_proxy_preserves_readonly_alias_during_script_execution() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let verified = authored.verify(&cancel);
    let read = function(&verified, "read").1;
    let update = function(&verified, "update").1;
    let prepared = Arc::new(Mutex::new(Vec::new()));
    let reads = Arc::new(Mutex::new(Vec::new()));
    let observed = prepared.clone();
    let observed_reads = reads.clone();
    let (bindings, schema) = authored.install(
        move |hp| observed_reads.lock().unwrap().push(hp),
        move |old, next| observed.lock().unwrap().push((old, next)),
    );
    let linked =
        Published::link_with_bindings(verified, Bindings::host(bindings), &cancel).unwrap();
    let read = linked.bind_named(&read).unwrap();
    let update = linked.bind_named(&update).unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let writable = vm.host_root(handle, schema.ty()).unwrap();
    let readonly = vm.host_root(handle.readonly(), schema.ty()).unwrap();
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&readonly)], &cancel)
            .unwrap(),
        Value::Scalar(10)
    ));
    let arguments = |root| {
        [
            Argument::Ref(root),
            Argument::Scalar(21),
            Argument::Scalar(34),
        ]
    };
    assert!(matches!(
        vm.run_named(&update, &arguments(&writable), &cancel)
            .unwrap(),
        Value::Scalar(34)
    ));
    let Err(error) = vm.run_named(&update, &arguments(&readonly), &cancel) else {
        panic!("script must not write through the readonly proxy");
    };
    assert!(matches!(error.fault, Fault::Host(HostFault::Readonly)));
    assert_eq!(*prepared.lock().unwrap(), [(10, 21), (21, 34)]);
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&readonly)], &cancel)
            .unwrap(),
        Value::Scalar(34)
    ));

    // The rooted alias keeps its proxy alive, not the Rust registration. The
    // replacement must not be visible through that proxy even after slot reuse.
    vm.remove_host(handle).unwrap();
    let replacement = vm.insert_host(&schema, 52_i32).unwrap();
    let replacement = vm.host_root(replacement, schema.ty()).unwrap();
    let Err(error) = vm.run_named(&read, &[Argument::Ref(&readonly)], &cancel) else {
        panic!("the old rooted proxy must not read the replacement");
    };
    assert!(matches!(error.fault, Fault::Host(HostFault::StaleHandle)));
    assert_eq!(*reads.lock().unwrap(), [10, 34, 34]);
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&replacement)], &cancel)
            .unwrap(),
        Value::Scalar(52)
    ));
    assert_eq!(*reads.lock().unwrap(), [10, 34, 34, 52]);
}

#[test]
fn host_interface_box_retains_only_durable_receivers() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let (mut vm, [view, read, read_boxed], schema) =
        authored.link(["view", "read_view", "read_boxed"], &cancel);
    let handle = vm.insert_host(&schema, 42_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let Ok(Value::Ref(boxed)) = vm.run_named(&view, &[Argument::Ref(&player)], &cancel) else {
        panic!("the durable receiver must be admitted");
    };
    drop(player);
    // SAFETY: the box has the sole root path to the Host proxy.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.run_named(&read, &[Argument::Ref(&boxed)], &cancel),
        Ok(Value::Scalar(42))
    ));
    vm.remove_host(handle).unwrap();
    let Err(revoked) = vm.run_named(&read, &[Argument::Ref(&boxed)], &cancel) else {
        panic!("the box must not grant authority after revocation");
    };
    assert!(matches!(revoked.fault, Fault::Host(HostFault::StaleHandle)));

    // No reference returns from this entry. The box itself must be rejected,
    // rather than relying on a separate check when a value leaves the VM.
    let Err(scoped) = vm.run_scoped_host(&schema, &mut 17_i32, &read_boxed, &[], &cancel) else {
        panic!("the scoped receiver must not be boxed");
    };
    assert!(matches!(
        scoped.fault,
        Fault::Host(HostFault::ScopedRetention)
    ));
    let location = scoped.location.unwrap();
    let body = vm.view.revision.code.body(location.body).unwrap();
    assert_eq!(
        body.instruction(location.pc).opcode(),
        Opcode::MakeInterface
    );
}

#[test]
fn scoped_script_preparation_cancellation_obeys_execution_policy() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let verified = authored.verify(&cancel);
    let update = function(&verified, "update").1;
    let prepared = Arc::new(Mutex::new(Vec::new()));
    let observed = prepared.clone();
    let cancel_during_prepare = cancel.clone();
    let (bindings, schema) = authored.install(
        |_| {},
        move |old, next| {
            observed.lock().unwrap().push((old, next));
            if next == 89 {
                cancel_during_prepare.cancel();
            }
        },
    );
    let linked =
        Published::link_with_bindings(verified, Bindings::host(bindings), &cancel).unwrap();
    let slot = linked.function_ref(&update).unwrap();
    let update = linked.bind_named(&update).unwrap();
    let mut vm = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    let mut hp = 10_i32;
    let result = vm.run_scoped_host(
        &schema,
        &mut hp,
        &update,
        &[Argument::Scalar(20), Argument::Scalar(89)],
        &cancel,
    );
    if EXECUTION_CANCELLATION {
        let Err(error) = result else {
            panic!("the second Host write must be cancelled before commit");
        };
        assert!(matches!(error.fault, Fault::Cancelled));
        let location = error.location.unwrap();
        assert_eq!(location.body, linked.revision.body_index(slot).unwrap());
        assert_eq!(
            linked
                .revision
                .function(slot)
                .unwrap()
                .instruction(location.pc)
                .opcode(),
            Opcode::HostSetFieldScalar
        );
    } else {
        assert!(matches!(result, Ok(Value::Scalar(89))));
    }
    assert!(cancel.check().is_err());
    assert_eq!(*prepared.lock().unwrap(), [(10, 20), (20, 89)]);
    let previous = if EXECUTION_CANCELLATION { 20 } else { 89 };
    assert_eq!(hp, previous);

    assert!(matches!(
        vm.run_scoped_host(
            &schema,
            &mut hp,
            &update,
            &[Argument::Scalar(30), Argument::Scalar(40)],
            &CancellationToken::default(),
        )
        .unwrap(),
        Value::Scalar(40)
    ));
    assert_eq!(hp, 40);
    assert_eq!(
        *prepared.lock().unwrap(),
        [(10, 20), (20, 89), (previous, 30), (30, 40)]
    );
}

#[test]
fn scoped_host_at_await_omits_watches_but_rejects_live_player_and_range_capture() {
    let cancel = CancellationToken::default();
    let authored = retention_fixture(&cancel);
    let verified = authored.verify(&cancel);
    let cases = [("watch_only", false), ("watch_program_live", true)].map(|(name, live)| {
        let resume = super::resume_of(&verified, name).index();
        (
            function(&verified, name).1,
            BodyIndex::new(u32::try_from(resume).unwrap()),
            live,
        )
    });
    let (bindings, schema) = authored.install(|_| {}, |_, _| {});
    let linked = link_fixture(verified, bindings, &cancel);
    let mut vm = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    let durable = vm.insert_host(&schema, 12_i32).unwrap();
    let durable = vm.host_root(durable, schema.ty()).unwrap();

    for (factory, entry, program_live) in cases {
        let factory = linked
            .revision
            .body_index(linked.function_ref(&factory).unwrap())
            .unwrap();
        let resume = linked.revision.code.resolved(factory).child(entry);
        let (gate, _completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let mut hp = 12_i32;
        #[cfg(all(feature = "debugger", not(target_family = "wasm")))]
        let endpoint = vm.listen_debugger(Default::default());
        vm.host
            .as_mut()
            .unwrap()
            .scope_host(&schema, &mut hp, |access, scoped| {
                let handle = access.admit_scoped(&scoped, schema.ty()).unwrap();
                let slot = vm.heap.alloc_host_handle(handle).unwrap();
                // SAFETY: the live scope owns this freshly allocated same-actor proxy.
                let _root = unsafe { vm.heap.root(slot) }.unwrap();
                let mut scratch = Scratch::default();
                let mut observe = |_: &mut _, scratch: &mut Scratch, frame: CallFrame, op| {
                    if op == Opcode::Await {
                        let body = resume.body.function();
                        let local = body
                            .debug_locals()
                            .iter()
                            .find(|local| {
                                local.name == "player"
                                    && local.bank == SlotBank::Ref
                                    && local.pcs.contains(&(body.word_pc(frame.pc) as u32))
                            })
                            .expect("Host parameter is visible at Await");
                        // Normal entry uses a durable Host. Inject the real scoped loan
                        // only at Await, so capture (not Future creation) owns rejection.
                        scratch.refs[frame.ref_base as usize + usize::from(local.slot)] = slot;
                        if !program_live {
                            let wrapped = body
                                .debug_locals()
                                .iter()
                                .find(|local| local.name == "wrapped")
                                .unwrap();
                            let index = usize::from(wrapped.slot);
                            let home = body.values.as_ref().unwrap().home(index).unwrap();
                            let mask = body.park(frame.pc).unwrap().words(index / 64);
                            assert_ne!(mask[1] & (1 << (index % 64)), 0);
                            scratch.refs[frame.absolute(home.start).roots] = slot;
                        }
                    }
                };
                let mut execution = Execution {
                    actor_data: &mut Default::default(),
                    conversion_limits: Default::default(),
                    native: None,
                    observation: None,
                    tasks: None,
                    image: &vm.view.revision,
                    scratch: &mut scratch,
                    heap: &mut vm.heap,
                    statics: &mut vm.statics,
                    limits: vm.limits,
                    cancel: &cancel,
                    host: Some(access),
                    #[cfg(feature = "debugger")]
                    debugger: vm.debugger.as_deref_mut(),
                    before_instruction: Some(&mut observe),
                };
                execution
                    .enter_body(
                        entry,
                        None,
                        Some(resume.clone()),
                        None,
                        &[
                            Argument::Ref(&durable),
                            Argument::Scalar(37),
                            Argument::Ref(&gate),
                        ],
                    )
                    .unwrap();
                let RunOutcome::Waiting(pending) =
                    execution.drive_loop(&mut FaultOrigin::Instruction).unwrap()
                else {
                    panic!("the incomplete Future must reach the Await boundary");
                };
                let frame = *execution.scratch.frames.last().unwrap();
                let body = execution.body(frame);
                assert_eq!(body.record(frame.pc).opcode(), Opcode::Await);
                let local = body
                    .debug_locals()
                    .iter()
                    .find(|local| {
                        local.name == "player"
                            && local.bank == SlotBank::Ref
                            && local.pcs.contains(&(body.word_pc(frame.pc) as u32))
                    })
                    .unwrap();
                let index = usize::from(local.slot);
                assert_eq!(
                    execution.scratch.refs[frame.ref_base as usize + index],
                    slot
                );
                let set = |word: u64| word & (1 << (index % 64)) != 0;
                let park = body.park(frame.pc).unwrap();
                assert_eq!(set(park.words(index / 64)[1]), !program_live);
                assert_eq!(set(park.words(index / 64)[0]), program_live);

                let captured = ParkedChain::capture(&mut execution, pending.slot);
                if program_live {
                    assert!(matches!(
                        captured,
                        Err(Fault::Host(HostFault::ScopedRetention))
                    ));
                    // Restore the direct parameter. The scoped proxy must now
                    // be reachable solely through the range's closure cell.
                    let original = execution.heap.root_slot(durable.root()).unwrap();
                    execution.scratch.refs[frame.ref_base as usize + index] = original;
                    check_range_capture(&mut execution, pending.slot, original, slot);
                } else {
                    let chain = captured.unwrap();
                    execution.heap.set_heap_limit(execution.heap.live_bytes());
                    let mut watch = |name| match chain
                        .prepare_watch(execution.heap, 0, name)
                        .unwrap()
                    {
                        ParkedWatch::Ready(value) => value,
                        ParkedWatch::Pack(_) => panic!("{name} must not request heap admission"),
                    };
                    assert!(watch("wrapped").ty().is_none());
                    assert!(watch("player").ty().is_none());
                    assert_eq!(watch("marker").scalar::<i32>(), Some(37));
                    execution.heap.set_heap_limit(usize::MAX);
                    #[cfg(all(feature = "debugger", not(target_family = "wasm")))]
                    debugger::inspect_restored(&mut execution, &chain, endpoint);
                }
            })
            .unwrap();
    }
}

fn check_range_capture(
    execution: &mut Execution<'_>,
    awaited: GcSlot,
    durable: GcSlot,
    scoped: GcSlot,
) {
    let frame = *execution.scratch.frames.last().unwrap();
    let body = execution.body(frame);
    let local = body
        .debug_locals()
        .iter()
        .find(|local| {
            local.name == "range"
                && local.bank == SlotBank::Ref
                && local.pcs.contains(&(body.word_pc(frame.pc) as u32))
        })
        .expect("range is live across Await");
    let index = usize::from(local.slot);
    let park = body.park(frame.pc).unwrap();
    assert_ne!(park.words(index / 64)[0] & (1 << (index % 64)), 0);
    let range = execution.scratch.refs[frame.ref_base as usize + index];
    // Creation and ordinary cell writes reject scoped proxies earlier. Model
    // the changed edge only at the real suspension boundary, after both checks.
    // SAFETY: the intact frame roots the range, its closure and its single
    // capture cell. Both same-actor proxies are separately rooted in scope.
    let cell = unsafe {
        let &[closure] = execution.heap.refs(range).unwrap() else {
            panic!("expected one range endpoint");
        };
        assert!(execution.heap.callable(closure).is_some());
        let &[cell] = execution.heap.refs(closure).unwrap() else {
            panic!("expected one mutable capture");
        };
        assert_eq!(execution.heap.refs(cell).unwrap(), &[durable]);
        execution.heap.set_ref(cell, 0, scoped).unwrap();
        cell
    };
    assert!(matches!(
        ParkedChain::capture(execution, awaited),
        Err(Fault::Host(HostFault::ScopedRetention))
    ));
    // SAFETY: failed capture preserves the frame and the live cell. Restore
    // its original edge before the scope ends and retry the identical wait.
    unsafe { execution.heap.set_ref(cell, 0, durable) }.unwrap();
    ParkedChain::capture(execution, awaited).unwrap();
}

fn assert_generic_storage(
    vm: &Vm,
    result: Result<Value, ExecutionError>,
    callee: &str,
    opcode: Opcode,
) {
    // The generic application owns the faulting instruction, not its caller.
    let location = result.as_ref().err().unwrap().location.as_ref().unwrap();
    assert_eq!(location.image_id, vm.view.revision.image_id());
    assert_eq!(location.function.declaration.name(), Some(callee));
    let code = vm.view.revision.code.select(location.body);
    assert_host_storage(code, result, opcode);
}

#[test]
fn durable_host_is_rejected_by_array_and_enum_construction_after_operand_effects() {
    let cancel = CancellationToken::default();
    let (mut vm, [make, repeat, nested, opaque, wrap, read], schema) = storage_fixture(&cancel)
        .link(
            [
                "make_array",
                "repeat_array",
                "store_nested",
                "call_opaque",
                "wrap",
                "read",
            ],
            &cancel,
        );
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let args = [Argument::Ref(&player)];

    let result = vm.run_named(&make, &args, &cancel);
    assert_generic_storage(&vm, result, "singleton", Opcode::MakeArrayRef);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 21);

    let result = vm.run_named(&repeat, &args, &cancel);
    assert_generic_storage(&vm, result, "triple", Opcode::ArrayRepeatRef);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 22);

    let result = vm.run_named(&nested, &args, &cancel);
    assert_generic_storage(&vm, result, "singleton", Opcode::MakeArrayRef);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 23);
    // The same capability behind a closure edge is opaque to ordinary storage.
    assert_eq!(run_scalar(&mut vm, &opaque, &args, &cancel), 23);

    // The enum has just one reference. Its tuple still exposes the Host edge.
    let result = vm.run_named(&wrap, &args, &cancel);
    assert_host_storage(entry_code(&vm, &wrap), result, Opcode::MakeEnum);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 24);
}

#[test]
fn typed_host_stores_reject_before_replacing_an_existing_field_or_element() {
    let cancel = CancellationToken::default();
    let (mut vm, [field, element, read], schema) =
        storage_fixture(&cancel).link(["mutate_field", "mutate_player", "read"], &cancel);
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let previous = vm.insert_host(&schema, 20_i32).unwrap();
    let previous = vm.host_root(previous, schema.ty()).unwrap();
    let old = vm.heap.root_slot(previous.root()).unwrap();
    // Ordinary constructors reject these initial contents. Seed the exact
    // receiver shapes below the VM; never substitute a differently typed RHS.
    for (entry, op, hp) in [
        (&field, Opcode::SetStructFieldRef, 33),
        (&element, Opcode::ArraySetRef, 31),
    ] {
        let body = entry_body(&vm, entry);
        let ty = body.signature.params[0].clone();
        let site = body
            .packed_instructions()
            .find(|i| i.opcode() == op)
            .unwrap();
        assert_eq!(site.without_components().dispatch, Dispatch::Word(op));
        // SAFETY: the old durable proxy is rooted and no collection intervenes
        // before rooting the exact Holder<(Player, i32)> or [Player].
        let (receiver, original) = unsafe {
            let (slot, original) = if op == Opcode::SetStructFieldRef {
                let pair = vm.heap.alloc_tuple(&[old], &[7]).unwrap();
                let holder = vm
                    .heap
                    .alloc_struct(vm.view.revision.epoch(), &[pair], &[])
                    .unwrap();
                (holder, pair)
            } else {
                let array = vm
                    .heap
                    .init_array(ArrayInit::RepeatRef(old, 1), |_, _| Ok::<_, GcError>(()))
                    .unwrap();
                (array, old)
            };
            (
                TypedRoot {
                    ty,
                    root: vm.heap.root(slot).unwrap(),
                },
                original,
            )
        };
        let args = [Argument::Ref(&receiver), Argument::Ref(&player)];
        let result = vm.run_named(entry, &args, &cancel);
        assert_host_storage(entry_code(&vm, entry), result, op);
        assert_idle(vm.dedicated.as_deref().unwrap());
        let slot = vm.heap.root_slot(receiver.root()).unwrap();
        // SAFETY: the receiver remains externally rooted after rejection.
        unsafe {
            if op == Opcode::SetStructFieldRef {
                assert_eq!(vm.heap.refs(slot).unwrap(), &[original]);
            } else {
                assert_eq!(vm.heap.array_ref(slot, 0).unwrap(), original);
            }
        }
        assert_eq!(run_scalar(&mut vm, &read, &args[1..], &cancel), hp);
    }
}

#[test]
#[cfg(target_pointer_width = "64")]
fn live_handle_keeps_proven_stores_and_unboxed_constructors_in_registers() {
    let cancel = CancellationToken::default();
    let (mut vm, [publish, nest], schema) =
        storage_fixture(&cancel).link(["publish", "nest"], &cancel);
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let _player = vm.host_root(handle, schema.ty()).unwrap();
    let body = entry_body(&vm, &publish);
    for action in [Dispatch::SafeSetStructFieldRef, Dispatch::SafeArraySetRef] {
        assert!(body.packed_instructions().any(|i| i.dispatch == action));
    }
    for (entry, action) in [
        (&publish, Dispatch::SafeEnumPortable),
        (&nest, Dispatch::SafeEnumRef),
    ] {
        assert!(
            entry_body(&vm, entry)
                .packed_instructions()
                .any(|i| { i.dispatch == action && i.original_opcode() == Opcode::MakeEnum }),
            "missing {action:?}"
        );
    }
    let direct = run_ref(&mut vm, &publish, &[], &cancel);
    let nested = run_ref(&mut vm, &nest, &[], &cancel);
    let array = vm.heap.root_slot(direct.root()).unwrap();
    // SAFETY: the direct carrier roots the packed Label array.
    assert_eq!(unsafe { vm.heap.array_scalar(array, 0) }.unwrap(), 2);
    assert_eq!(
        vm.heap.root_slot(nested.root()).unwrap(),
        GcSlot::inline_enum(0, Some(1)).unwrap()
    );
    let scratch = vm.dedicated.as_deref().unwrap();
    assert_eq!(scratch.general_ref_store_effects, 0);
    assert_eq!(scratch.general_enum_effects, 0);
    assert_idle(scratch);
}

#[test]
fn rejected_host_overwrite_preserves_the_ready_static_root() {
    let cancel = CancellationToken::default();
    let (mut vm, [supply, overwrite, read, initialized], schema) = host_static_fixture(&cancel)
        .link(
            ["supply", "overwrite_static", "read", "initialized_hp"],
            &cancel,
        );
    let handle = vm.insert_host(&schema, 31_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let args = [Argument::Ref(&player)];
    vm.run_named(&supply, &args, &cancel).unwrap();
    let handle = vm.insert_host(&schema, 20_i32).unwrap();
    let previous = vm.host_root(handle, schema.ty()).unwrap();
    let slot = entry_body(&vm, &overwrite)
        .packed_instructions()
        .find(|op| op.opcode() == Opcode::StoreStaticRef)
        .unwrap()
        .index();
    vm.seed_static_ref(slot, &previous);
    let result = vm.run_named(&overwrite, &[], &cancel);
    assert_host_storage(entry_code(&vm, &overwrite), result, Opcode::StoreStaticRef);
    assert_eq!(
        vm.heap.static_root(slot),
        vm.heap.root_slot(previous.root()).unwrap()
    );
    assert_eq!(run_scalar(&mut vm, &initialized, &[], &cancel), 20);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 32);
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn live_handle_preserves_packed_array_mutation_and_reflection() {
    let cancel = CancellationToken::default();
    let (mut vm, [saved, mutate], schema) =
        storage_fixture(&cancel).link(["saved", "mutate_element"], &cancel);
    let handle = vm.insert_host(&schema, 10_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let initial = run_ref(&mut vm, &saved, &[], &cancel);
    let initial_slot = vm.heap.root_slot(initial.root()).unwrap();
    let TyKind::Array(label) = initial.ty().kind() else {
        panic!("expected an array of labels");
    };
    // SAFETY: the external root keeps the original array alive.
    assert_eq!(unsafe { vm.heap.array_len(initial_slot) }.unwrap(), 1);
    let reflected = |vm: &mut Vm| {
        let Value::Ref(value) = vm.reflect_get_index(&initial, 0, label, &cancel).unwrap() else {
            panic!("expected a label");
        };
        let slot = vm.heap.root_slot(value.root()).unwrap();
        // SAFETY: the reflected result keeps a boxed or immediate enum live.
        let tag = unsafe { vm.heap.layout_tag(slot) }.unwrap();
        (value, tag)
    };
    let (original, tag) = reflected(&mut vm);
    assert_eq!(tag, 0);

    vm.run_named(&mutate, &[Argument::Ref(&player)], &cancel)
        .unwrap();
    let current = run_ref(&mut vm, &saved, &[], &cancel);
    assert_eq!(vm.heap.root_slot(current.root()).unwrap(), initial_slot);
    assert_eq!(
        vm.dedicated.as_deref().unwrap().general_ref_store_effects,
        0
    );
    assert_eq!(reflected(&mut vm).1, 1);
    vm.reflect_set_index(&initial, 0, (label, Argument::Ref(&original)), &cancel)
        .unwrap();
    assert_eq!(reflected(&mut vm).1, 0);
}

// E0406 excludes this static from Script, but Compact can still express
// INITIALIZED: Player = fetch_player(), plus a typed read and overwrite.
fn host_static_fixture(cancel: &CancellationToken) -> AuthoredHost {
    let mut fixture = storage_fixture(cancel);
    let mut program = wire::decode(&fixture.bytes, cancel).unwrap();
    let fetch = program
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("fetch_player"))
        .unwrap();
    let player = program.functions[fetch].signature.result.clone();
    let (initializer, slot) = add_initializer(&mut program, "INITIALIZED", player.clone());
    program.modules[0].statics[slot as usize].contract.mutable = true;
    let call = Operands::CallDirect {
        ref_base: 0,
        scalar_base: 0,
        target: fetch as u32,
        result: ResultSlot::Ref(0),
    };
    let body = &mut program.functions[initializer];
    body.refs.push(SlotType::Value(player.clone()));
    emit(body, Opcode::CallDirect, call);
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let writer = add_body(
        &mut program,
        "overwrite_static",
        Ty::builtin(BuiltinType::Unit),
    );
    let body = &mut program.functions[writer];
    body.refs.push(SlotType::Value(player.clone()));
    emit(body, Opcode::CallDirect, call);
    emit(
        body,
        Opcode::StoreStaticRef,
        Operands::Index {
            reg: 0,
            index: slot,
        },
    );
    emit(body, Opcode::ReturnUnit, Operands::None);

    let int = Ty::builtin(BuiltinType::I32);
    let reader = add_body(&mut program, "initialized_hp", int.clone());
    let body = &mut program.functions[reader];
    body.refs.push(SlotType::Value(player));
    body.scalars.push(SlotType::Value(int));
    emit(
        body,
        Opcode::LoadStaticRef,
        Operands::Index {
            reg: 0,
            index: slot,
        },
    );
    emit(
        body,
        Opcode::HostGetFieldScalar,
        Operands::Field {
            receiver: 0,
            value: 0,
            field: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    fixture.bytes = wire::encode(&program, cancel).unwrap();
    fixture
}

#[test]
fn static_initializer_returning_a_host_fails_once_without_undoing_effects() {
    let cancel = CancellationToken::default();
    let (mut vm, [supply, initialized_hp, read], schema) =
        host_static_fixture(&cancel).link(["supply", "initialized_hp", "read"], &cancel);
    let handle = vm.insert_host(&schema, 40_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let args = [Argument::Ref(&player)];
    assert!(matches!(
        vm.run_named(&supply, &args, &cancel),
        Ok(Value::Unit)
    ));

    let result = vm.run_named(&initialized_hp, &[], &cancel);
    let slot = (0..vm.view.revision.static_count())
        .find(|&slot| {
            vm.view.revision.static_contract(slot).declaration.name() == Some("INITIALIZED")
        })
        .unwrap();
    let recipe = vm.view.revision.static_recipe(slot);
    let code = &recipe.body.unit;
    let initializer = recipe.body.local();
    let location = assert_host_storage(code, result, Opcode::ReturnRef);
    assert_eq!(location.body, initializer);
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 41);

    let Err(ExecutionError {
        fault: Fault::StaticFailed {
            slot: failed,
            failure,
        },
        ..
    }) = vm.run_named(&initialized_hp, &[], &cancel)
    else {
        panic!("the rejected initializer must remain failed");
    };
    assert_eq!(failed as usize, slot);
    assert!(vm.heap.static_root(failed).is_null());
    assert_eq!(failure.to_string(), Fault::HostStorage.to_string());
    let original = failure.location.as_ref().unwrap();
    assert_eq!((original.body, original.pc), (location.body, location.pc));
    assert_eq!(run_scalar(&mut vm, &read, &args, &cancel), 41);
}

#[test]
fn durable_host_survives_cold_future_and_pending_await_without_an_external_root() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) =
        retention_fixture(&cancel).link(["update_after_wait"], &cancel);
    let handle = vm.insert_host(&schema, 13_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_ref(
        &mut vm,
        &factory,
        &[Argument::Ref(&player), Argument::Ref(&pending)],
        &cancel,
    );
    drop((player, pending));
    // SAFETY: the VM is idle and the cold Future owns the captured inputs.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let task = vm.start_task(&future).unwrap();
    drop(future);
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    // SAFETY: the chain is parked and registered with the heap; Scratch is idle.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(completion.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().expect("resumed task result");
    assert!(
        matches!(outcome.as_ref(), Ok(Value::Scalar(20))),
        "unexpected fault: {:?}",
        outcome.as_ref().as_ref().err()
    );
}

#[test]
fn active_host_operation_blocks_retention_through_a_closure_and_its_capture_cell() {
    let cancel = CancellationToken::default();
    let (mut vm, [store, make, invoke], schema) =
        retention_fixture(&cancel).link(["store_range", "make_swap", "invoke_swap"], &cancel);
    let handle = vm.insert_host(&schema, 13_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let result = vm.run_named(&store, &[Argument::Ref(&player)], &cancel);
    assert_host_storage(entry_code(&vm, &store), result, Opcode::MakeStruct);

    let swap = run_ref(&mut vm, &make, &[Argument::Ref(&player)], &cancel);
    drop(player);
    // SAFETY: the VM is idle. Only the returned value roots the closure endpoint.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let wrapper = vm.heap.root_slot(swap.root()).unwrap();

    {
        let during_store = CancellationToken::default();
        let mut scratch = Scratch::default();
        let execution = Execution {
            actor_data: &mut Default::default(),
            conversion_limits: Default::default(),
            native: None,
            observation: None,
            tasks: None,
            image: &vm.view.revision,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &during_store,
            host: Some(vm.host.as_mut().unwrap().access()),
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: None,
        };
        // Unlike a transparent tuple, the stored range's closure can hold
        // a proxy. Retention must still reach it through the capture cell.
        // The scalar adapters cannot reenter, so exercise the retention check
        // under a real reservation at their common VM boundary.
        execution
            .host
            .as_ref()
            .unwrap()
            .with_reservation(handle, HostBorrow::Shared, |_| {
                assert!(matches!(
                    execution.check_parkable(&[wrapper], false),
                    Err(Fault::Host(HostFault::BorrowConflict))
                ));
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            execution.check_parkable(&[wrapper], false),
            Ok(true)
        ));
        // Opaque field publication must not split a completed storage edit
        // from the following length and revision updates, even with Host active.
        during_store.cancel();
        execution.reject_host_storage(&[wrapper]).unwrap();
        assert_eq!(execution.check_cancel().is_err(), EXECUTION_CANCELLATION);
    }

    let next = vm.insert_host(&schema, 26_i32).unwrap();
    let next = vm.host_root(next, schema.ty()).unwrap();
    let args = [Argument::Ref(&swap), Argument::Ref(&next)];
    // The store failed, not the preceding Host write.
    assert_eq!(run_scalar(&mut vm, &invoke, &args, &cancel), 29);
    assert_eq!(run_scalar(&mut vm, &invoke, &args, &cancel), 26);
}

fn storage_fixture(cancel: &CancellationToken) -> AuthoredHost {
    AuthoredHost::compile_fixture("compact-kernel-host-storage.kgr", STORAGE, None, cancel)
}

fn retention_fixture(cancel: &CancellationToken) -> AuthoredHost {
    AuthoredHost::compile_fixture(
        "compact-kernel-host-retention.kgr",
        RETENTION,
        Some(|module| {
            module.package().as_str() == "kagari-core"
                && matches!(
                    module.segment(0),
                    Some(
                        "future"
                            | "array"
                            | "cmp"
                            | "option"
                            | "default"
                            | "ops"
                            | "iter"
                            | "result"
                            | "convert"
                            | "char"
                            | "str"
                            | "fmt"
                    )
                )
                || module.package().as_str() == "kagari-alloc" && module.path_eq(&["string"])
        }),
        cancel,
    )
}

fn run_ref(
    vm: &mut Vm,
    entry: &NamedEntry,
    args: &[Argument<'_>],
    cancel: &CancellationToken,
) -> TypedRoot {
    let Value::Ref(root) = vm.run_named(entry, args, cancel).unwrap() else {
        panic!("expected a reference result");
    };
    root
}

fn run_scalar(
    vm: &mut Vm,
    entry: &NamedEntry,
    args: &[Argument<'_>],
    cancel: &CancellationToken,
) -> u64 {
    let Value::Scalar(bits) = vm.run_named(entry, args, cancel).unwrap() else {
        panic!("expected a scalar result");
    };
    bits
}

fn entry_body<'a>(vm: &'a Vm, entry: &NamedEntry) -> &'a PreparedFunc {
    let image = &vm.view.revision;
    image.function(image.resolve_named(entry).unwrap()).unwrap()
}

fn entry_code<'a>(vm: &'a Vm, entry: &NamedEntry) -> &'a Unit {
    let slot = vm.view.revision.resolve_named(entry).unwrap();
    vm.view
        .revision
        .code
        .select(vm.view.revision.body_index(slot).unwrap())
}

fn assert_host_storage(
    code: &Unit,
    result: Result<Value, ExecutionError>,
    opcode: Opcode,
) -> Location {
    let Err(error) = result else {
        panic!("{opcode:?} accepted a Host root");
    };
    assert!(matches!(error.fault, Fault::HostStorage), "{error:?}");
    let location = error.location.unwrap();
    assert_eq!(
        code.body(location.body)
            .unwrap()
            .instruction(location.pc)
            .opcode(),
        opcode
    );
    location
}
