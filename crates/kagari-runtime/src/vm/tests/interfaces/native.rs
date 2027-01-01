use std::{assert_matches, convert::Infallible, num::NonZeroUsize, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{
        CompactModule, CompactProgram, CompactTarget, CompactVTable, ModuleRef, contract::Row,
    },
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program},
};
use kagari_core_source::{ALLOC_PACKAGE_ID, CORE_PACKAGE_ID, include_foundation};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    ids::FunctionRef,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use crate::{
    code::{
        Bindings, LinkError, Published,
        tests::{patch, projection::ProjectionOnly, with_operands},
    },
    compact::jit::{JitMode, JitPreparationConfig},
    heap::{
        GcHeap, InterfaceReceiver,
        storage::native::{NativeEdges, NativePayload},
    },
    native::{
        binding::{
            Managed, ManagedOutput, NativeBindings, NativeFault, NativeFn, NativeLinkFault,
            NativeRef, ReferenceType, Script, storage::StorageType, typed,
        },
        bundled::CompactProviders,
        managed::{ExactTarget, NativeIdentity},
    },
    vm::{
        Argument, CallFrame, Execution, Fault, Returned, RuntimeLimits, Scratch, SharedProgram,
        Value, Vm,
        call::Reply,
        conversion::types::Converted,
        interfaces::{InterfaceDispatch, InterfaceMode},
        native::{
            NativeCtx,
            guard::{GuardOperation, GuardOwner},
        },
        roots::RootSite,
        tests::{assert_idle, function},
    },
};

use super::rooted;

const URI: &str = "compact-kernel-native-interface.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-native-interface.kgr");

struct Meter(i32);

impl ReferenceType for Meter {
    fn ty() -> Ty {
        let module = SourceFile::new(URI, "").module_identity().clone();
        Ty::native_object(NominalTy {
            declaration: DefinitionId::root(module)
                .unwrap()
                .child(DefinitionKind::NativeType, "Meter", 0)
                .unwrap(),
            arguments: vec![],
            associated_types: Default::default(),
        })
    }
}

impl NativeIdentity for Meter {
    type Origin = ExactTarget;
    const NAME: &'static str = "Meter";

    fn exact_type() -> Option<Ty> {
        Some(Self::ty())
    }
}

impl StorageType for Meter {}

// SAFETY: the payload has no heap edges.
unsafe impl NativePayload for Meter {
    const EDGES: Option<NativeEdges<Self>> = None;
}

struct NewMeter;

impl NativeFn for NewMeter {
    type Args = (i32,);
    type Output = ManagedOutput<Meter>;

    fn call(cx: &mut NativeCtx<'_, '_>, (value,): Self::Args) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(Meter(value))
    }
}

struct CopyMeter;

impl NativeFn for CopyMeter {
    type Args = (Managed<Meter>,);
    type Output = ManagedOutput<Meter>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (receiver,): (NativeRef<'call, Managed<Meter>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.return_reference(&receiver)
    }
}

struct Samples;

impl NativeFn for Samples {
    type Args = (Managed<Meter>,);
    type Output = ManagedOutput<Converted<(i32, i32)>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (receiver,): (NativeRef<'call, Managed<Meter>>,),
    ) -> Result<Self::Output, NativeFault> {
        let reading = cx.borrow(&receiver)?.0;
        let samples = cx.encode_value((reading, 17))?;
        if reading < 0 {
            return Err(NativeFault::Failed("no sample"));
        }
        Ok(samples)
    }
}

type Adjust = Script<(i32,), i32>;
type ScoreArgs<'a> = (
    NativeRef<'a, Managed<Meter>>,
    i32,
    NativeRef<'a, Managed<Meter>>,
    NativeRef<'a, Adjust>,
);

struct Score<const BIAS: i32>;

impl<const BIAS: i32> NativeFn for Score<BIAS> {
    type Args = (Managed<Meter>, i32, Managed<Meter>, Adjust);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (receiver, delta, other, adjust): ScoreArgs<'call>,
    ) -> Result<i32, NativeFault> {
        if delta == -1 {
            cx.cancel().cancel();
            return Err(NativeFault::Failed(
                "provider error must not mask cancellation",
            ));
        }
        let result = cx
            .call_script(&adjust, &[Argument::Scalar(delta as u64)])
            .map_err(|error| NativeFault::from(error.fault))?;
        let Value::Scalar(adjusted) = result else {
            panic!("expected an i32 callback result")
        };
        Ok(cx.borrow(&receiver)?.0 * 100 + cx.borrow(&other)?.0 * 10 + adjusted as i32 + BIAS)
    }
}

type HaltArgs<'call> = (NativeRef<'call, Managed<Meter>>, bool);

struct Halt;

impl NativeFn for Halt {
    type Args = (Managed<Meter>, bool);
    type Output = Infallible;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (receiver, interrupt): HaltArgs<'call>,
    ) -> Result<Self::Output, NativeFault> {
        if cx.borrow(&receiver)?.0 != 3 {
            return Err(NativeFault::Failed("unexpected meter"));
        }
        if interrupt {
            cx.cancel().cancel();
        }
        Err(NativeFault::Failed("meter halted"))
    }
}

struct UnitHalt;

impl NativeFn for UnitHalt {
    type Args = (Managed<Meter>, bool);
    type Output = ();

    fn call<'call>(_: &mut NativeCtx<'call, '_>, _: HaltArgs<'call>) -> Result<(), NativeFault> {
        panic!("Unit cannot implement the Never contract")
    }
}

fn provider(owner: &ModuleIdentity) -> ExecutableModule {
    let root = DefinitionId::root(owner.clone()).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let integer = Ty::builtin(BuiltinType::I32);
    let never = Ty::builtin(BuiltinType::Never);
    let boolean = Ty::builtin(BuiltinType::Bool);
    let meter = Meter::ty();
    let TyKind::NativeObject(storage) = meter.kind() else {
        unreachable!()
    };
    let callback = Ty::new(TyKind::Function {
        params: vec![integer.clone()],
        result: Box::new(integer.clone()),
    });
    let declaration = |id: DefinitionId, params: &[(&str, &Ty)], result: &Ty| NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: id.name().unwrap().into(),
                params: params
                    .iter()
                    .map(|&(name, ty)| Param {
                        name: name.into(),
                        ty: ty.clone(),
                        mutable: false,
                    })
                    .collect(),
                generic_params: vec![],
                bounds: vec![],
                return_type: result.clone(),
            },
            implementation: CallableImplementation::Native(id.clone()),
            host_policy: None,
            method_policy: Default::default(),
        },
        declaration: id,
        callable_requirements: vec![],
        concrete_result: None,
    };
    let method = |name| {
        implementation
            .child(DefinitionKind::Method, name, 0)
            .unwrap()
    };
    let score = [
        ("self", &meter),
        ("delta", &integer),
        ("other", &meter),
        ("adjust", &callback),
    ];
    let readout = Ty::interface(NominalTy {
        declaration: root.child(DefinitionKind::Trait, "Readout", 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let mut copy = declaration(method("copy"), &[("self", &meter)], &readout);
    copy.concrete_result = Some(meter.clone());
    ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![
            declaration(
                root.child(DefinitionKind::Function, "meter", 0).unwrap(),
                &[("value", &integer)],
                &meter,
            ),
            copy,
            declaration(
                method("samples"),
                &[("self", &meter)],
                &Ty::tuple(vec![integer.clone(); 2]),
            ),
            declaration(method("score"), &score, &integer),
            declaration(method("alternate"), &score, &integer),
            declaration(
                method("halt"),
                &[("self", &meter), ("interrupt", &boolean)],
                &never,
            ),
            declaration(
                root.child(DefinitionKind::Function, "stop", 0).unwrap(),
                &[("value", &meter), ("interrupt", &boolean)],
                &never,
            ),
        ],
        native_storage: vec![TypeDeclaration {
            declaration: storage.declaration.clone(),
            definition: TypeDef {
                name: "Meter".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn compile(source: &str, cancel: &CancellationToken) -> CompactProgram {
    let file = Arc::new(SourceFile::new(URI, source));
    let root = file.id();
    let provider = provider(file.module_identity());
    let checked = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&provider.identity, &provider)],
        cancel,
    )
    .unwrap();
    let mir = lower_program(&input, &Default::default()).unwrap();
    let draft = compact_emit::emit(&mir, cancel).unwrap();
    wire::decode(&wire::encode(&draft, cancel).unwrap(), cancel).unwrap()
}

fn bindings(with_score: bool) -> Bindings {
    let file = SourceFile::new(URI, "");
    let provider = provider(file.module_identity());
    let mut bindings = NativeBindings::default();
    bindings
        .bind_storage::<Meter>(&provider.native_storage[0])
        .unwrap();
    for declaration in provider.native_declarations {
        match declaration.declaration.name().unwrap() {
            "meter" => bindings
                .bind_operation(declaration, typed::<NewMeter>())
                .unwrap(),
            "copy" => bindings
                .bind_operation(declaration, typed::<CopyMeter>())
                .unwrap(),
            "samples" => bindings
                .bind_operation(declaration, typed::<Samples>())
                .unwrap(),
            "alternate" => bindings
                .bind_operation(declaration, typed::<Score<1000>>())
                .unwrap(),
            "halt" | "stop" => bindings
                .bind_operation(declaration, typed::<Halt>())
                .unwrap(),
            "score" if with_score => bindings
                .bind_operation(declaration, typed::<Score<0>>())
                .unwrap(),
            "score" => {}
            name => panic!("unexpected fixture declaration {name}"),
        }
    }
    Bindings {
        native: Some(Arc::new(bindings)),
        ..Bindings::default()
    }
}

fn import_index(module: &CompactModule, name: &str) -> u16 {
    let index = module
        .native_imports
        .iter()
        .position(|import| import.instance.declaration.name() == Some(name))
        .unwrap();
    u16::try_from(index).unwrap()
}

#[test]
fn retargeted_native_vtable_still_requires_every_import_to_be_installed() {
    let cancel = CancellationToken::default();
    let draft = compile(SOURCE, &cancel);
    let owner = draft.root.index();
    let module = &draft.modules[owner];
    let score = import_index(module, "score");
    let alternate = import_index(module, "alternate");
    assert_eq!(
        module.native_imports[usize::from(score)].signature,
        module.native_imports[usize::from(alternate)].signature
    );
    let mut forged = draft.clone();
    let CompactVTable::Definition(table) = &mut forged.modules[owner].vtables[0] else {
        unreachable!()
    };
    assert_eq!(
        table.targets[1],
        CompactTarget::Native(Row::new(draft.root, score.into()))
    );
    table.targets[1] = CompactTarget::Native(Row::new(draft.root, alternate.into()));
    Published::link_with_bindings(
        VerifiedCompactProgram::new(forged, &cancel).unwrap(),
        bindings(true),
        &cancel,
    )
    .unwrap();
    let verified = VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
    let direct_native = ["meter", "stop"].map(|name| u32::from(import_index(module, name)));
    for (index, _) in draft.functions.iter().enumerate() {
        for op in verified.instructions(FunctionRef::new(index)).unwrap() {
            if let Operands::CallNative { import, .. } = op.operands {
                assert!(direct_native.contains(&import));
            }
        }
    }
    assert_eq!(
        Published::link_with_bindings(verified, bindings(false), &cancel).unwrap_err(),
        LinkError::NativeImport {
            declaration: module.native_imports[usize::from(score)]
                .instance
                .declaration
                .clone(),
            source: NativeLinkFault::Missing,
        }
    );
}

#[test]
fn native_never_calls_require_exact_installation_and_preserve_the_provider_fault() {
    let cancel = CancellationToken::default();
    let draft = compile(SOURCE, &cancel);
    let verified = VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
    let module = &draft.modules[draft.root.index()];
    let [stop, halt] = ["stop", "halt"].map(|name| import_index(module, name));
    assert!(
        module.vtables[0]
            .definition()
            .unwrap()
            .targets
            .contains(&CompactTarget::Native(Row::new(draft.root, halt.into())))
    );
    let mut rejected = NativeBindings::default();
    for index in [stop, halt] {
        let import = &module.native_imports[usize::from(index)];
        assert!(import.signature.result.is_never());
        let provider = provider(&module.identity);
        let declaration = provider
            .native_declarations
            .iter()
            .find(|decl| decl.declaration == import.instance.declaration)
            .unwrap();
        assert_eq!(
            rejected.bind_operation(declaration.clone(), typed::<UnitHalt>()),
            Err(NativeLinkFault::Mismatch),
        );
    }

    let mut forged = draft.clone();
    forged.modules[draft.root.index()].native_imports[usize::from(stop)]
        .signature
        .result = Ty::builtin(BuiltinType::Unit);
    let changed = VerifiedCompactProgram::new(forged, &cancel).unwrap();
    assert!(
        matches!(Published::link_with_bindings(changed,bindings(true),&cancel),Err(LinkError::NativeImport{declaration,source:NativeLinkFault::Mismatch}) if declaration.name()==Some("stop"))
    );
    let sites = [
        ("stop_direct", Opcode::CallNative),
        ("stop_interface", Opcode::CallInterface),
    ]
    .map(|(name, opcode)| {
        let (body, identity) = function(&verified, name);
        assert!(verified.function(body).unwrap().signature.result.is_never());
        let code = verified.instructions(body).unwrap();
        let [call, guard] = code
            .windows(2)
            .find(|pair| {
                pair[0].opcode == opcode
                    && match pair[0].operands {
                        Operands::CallNative { import, .. } => import == u32::from(stop),
                        _ => true,
                    }
            })
            .unwrap()
        else {
            unreachable!()
        };
        assert!(matches!(
            call.operands,
            Operands::CallNative {
                result: ResultSlot::Unit,
                ..
            } | Operands::CallInterface {
                result: ResultSlot::Unit,
                ..
            }
        ));
        assert_eq!((guard.opcode, guard.start_pc), (Opcode::Trap, call.next_pc));
        let mut forged = draft.clone();
        forged.functions[body.index()].words[guard.start_pc] =
            encode(Opcode::ReturnUnit, Operands::None)
                .unwrap()
                .as_words()[0];
        assert_matches!(
            VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
            VerifyError::InvalidProduct {
                reason: "Never operation lacks its trap continuation",
                ..
            },
        );
        if let Operands::CallNative {
            ref_base,
            scalar_base,
            import,
            ..
        } = call.operands
        {
            let mut forged = draft.clone();
            let with_destination = encode(
                opcode,
                Operands::CallNative {
                    ref_base,
                    scalar_base,
                    result: ResultSlot::Scalar(0),
                    import,
                },
            )
            .unwrap();
            forged.functions[body.index()].words[call.start_pc..call.next_pc]
                .copy_from_slice(with_destination.as_words());
            assert_matches!(
                VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
                VerifyError::InvalidProduct {
                    reason: "Never operation has a destination",
                    ..
                },
            );
        }
        (identity, call.start_pc)
    });

    let (_, make) = function(&verified, "make");
    let staged = Published::link_with_bindings(verified, bindings(true), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.revision.clone(), RuntimeLimits::default());
    let make = staged.bind_named(&make).unwrap();
    let boxed = rooted(
        vm.run_named(&make, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    for ((identity, pc), value) in sites
        .into_iter()
        .zip([Argument::Scalar(3), Argument::Ref(&boxed)])
    {
        let entry = staged.bind_named(&identity).unwrap();
        for interrupt in [false, true] {
            let cancel = CancellationToken::default();
            let Err(failure) = vm.run_named(
                &entry,
                &[value, Argument::Scalar(u64::from(interrupt))],
                &cancel,
            ) else {
                panic!("Never provider completed successfully");
            };
            match (interrupt && EXECUTION_CANCELLATION, &failure.fault) {
                (false, Fault::Native(NativeFault::Failed("meter halted")))
                | (true, Fault::Cancelled) => {}
                _ => panic!("unexpected provider fault: {failure:?}"),
            }
            let location = failure.location.unwrap();
            assert_eq!((location.function.as_ref(), location.pc), (&identity, pc));
        }
    }
}

#[test]
fn native_vtable_keeps_dual_bank_arguments_live_through_reentry_gc_and_reload() {
    let cancel = CancellationToken::default();
    let draft = compile(SOURCE, &cancel);
    let module = &draft.modules[draft.root.index()];
    let table = module.vtables[0].definition().unwrap();
    let copy = import_index(module, "copy");
    assert_eq!(
        table.targets[0],
        CompactTarget::Native(Row::new(draft.root, copy.into()))
    );
    let adapter = module.native_imports[usize::from(copy)]
        .result_adapter
        .as_ref()
        .unwrap();
    assert_eq!(*adapter, Row::new(draft.root, 0));
    let score = import_index(module, "score");
    let verified = VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
    let [make, invoke] = ["make", "invoke"].map(|name| function(&verified, name).1);
    let staged = Published::link_with_bindings(verified, bindings(true), &cancel).unwrap();
    let invoke_slot = staged.function_ref(&invoke).unwrap();
    let [make, invoke] = [make, invoke].map(|id| staged.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(staged.clone()));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let boxed = rooted(
        vm.run_named(&make, &[Argument::Scalar(3)], &cancel)
            .unwrap(),
    );
    let args = |delta: i64| [Argument::Ref(&boxed), Argument::Scalar(delta as u64)];
    let mut collected = false;
    let mut observe = |heap: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, _: Opcode| {
        if scratch.reentry_depth == 1 && !collected {
            // SAFETY: both active bank suffixes remain rooted across the nested call.
            unsafe { heap.collect(&scratch.refs) }.unwrap();
            collected = true;
        }
    };
    let mut scratch = Scratch::default();
    assert!(matches!(
        Execution {
            actor_data: &mut Default::default(),
            conversion_limits: Default::default(),
            native: None,
            observation: None,
            tasks: None,
            image: &staged.revision,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &cancel,
            host: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: Some(&mut observe),
        }
        .run(invoke_slot, &args(2))
        .unwrap(),
        Value::Scalar(374)
    ));
    assert!(collected);
    assert_idle(&scratch);

    let draft = compile(&SOURCE.replace("value * 2", "value * 5"), &cancel);
    let module = &draft.modules[draft.root.index()];
    assert_eq!(import_index(module, "score"), score);
    let alternate = import_index(module, "alternate");
    // Both are vtable-only. The patch refers to the installed dispatch
    // row, whose exact selection is independent of local import order.
    let root = draft.root.index();
    let mut patch = with_operands(&staged, draft);
    patch.modules[root]
        .import_refs
        .swap(usize::from(score), usize::from(alternate));
    let candidate = patch::prepare(&staged, &patch, &cancel).unwrap();
    shared.publish(candidate).unwrap();
    assert!(matches!(
        vm.run_named(&invoke, &args(2), &cancel).unwrap(),
        Value::Scalar(380)
    ));

    let interrupt = CancellationToken::default();
    let Err(failure) = vm.run_named(&invoke, &args(-1), &interrupt) else {
        panic!("the cancelled Native method completed");
    };
    if EXECUTION_CANCELLATION {
        assert!(matches!(failure.fault, Fault::Cancelled));
    } else {
        assert!(matches!(
            failure.fault,
            Fault::Native(NativeFault::Failed(
                "provider error must not mask cancellation"
            ))
        ));
    }
    assert!(interrupt.check().is_err());
    assert!(matches!(
        vm.run_named(&invoke, &args(2), &cancel).unwrap(),
        Value::Scalar(380)
    ));
}

#[test]
fn native_method_commits_a_complete_tuple_for_vm_and_machine_callers() {
    let cancel = CancellationToken::default();
    let product = VerifiedCompactProgram::new(compile(SOURCE, &cancel), &cancel).unwrap();
    let (wire, caller) = function(&product, "difference");
    let (_, make) = function(&product, "make");
    let pc = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::CallInterface)
        .unwrap()
        .start_pc;
    let config =
        JitPreparationConfig::new(JitMode::Eager, Arc::new(ProjectionOnly::default()), false);
    let staged = Published::link_initial(product, bindings(true), &config, &cancel).unwrap();
    let caller = staged.function_ref(&caller).unwrap();
    let make = staged.bind_named(&make).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let banks = vm.view.revision.function(caller).unwrap().bank_extents;
    for reading in [3i64, -1] {
        let value = rooted(
            vm.run_named(&make, &[Argument::Scalar(reading as u64)], &cancel)
                .unwrap(),
        );
        // The same provider supplies a VM home when the machine entry declines.
        let outcome = vm.run(caller, &[Argument::Ref(&value)], &cancel);
        if reading < 0 {
            let Err(error) = outcome else {
                panic!("missing sample reached the tuple projection");
            };
            assert!(matches!(
                error.fault,
                Fault::Native(NativeFault::Failed("no sample"))
            ));
            assert_eq!(error.location.unwrap().pc, pc);
        } else {
            assert!(matches!(outcome, Ok(Value::Scalar(14))));
        }
        assert_idle(vm.dedicated.as_ref().unwrap());
        vm.with_execution(banks, &cancel, |execution| {
            execution.enter(caller, &[Argument::Ref(&value)]).unwrap();
            let body = execution.image.function(caller).unwrap();
            execution
                .enter_native_window(execution.scratch.frames[0], body)
                .unwrap();
            let frame = execution.publish_site(body.exec_pc(pc), RootSite::Suspended);
            let home = body
                .native_output(frame.pc)
                .expect("native tuple destination");
            let (op, _) = body.native_site(frame.pc);
            let start = usize::from(home.first);
            // The machine publishes the receiver, then the adapter owns
            // the outgoing window up to the moment it returns.
            execution.scratch.refs[op.a() as usize] = execution.scratch.refs[0];
            execution.scratch.scalars[start..start + 2].fill(99);
            let reply = execution.call_interface(frame, body, &op, InterfaceMode::Native(None));
            let expected = if reading < 0 {
                assert!(matches!(
                    reply,
                    Err(Fault::Native(NativeFault::Failed("no sample")))
                ));
                [99, 99]
            } else {
                let InterfaceDispatch::CompletedNative(Reply::Components(parts)) = reply.unwrap()
                else {
                    panic!("incomplete tuple")
                };
                assert_eq!(parts.words.as_slice(), &[3, 17]);
                [3, 17]
            };
            assert_eq!(&execution.scratch.scalars[start..start + 2], &expected);
            assert!(execution.scratch.refs[usize::from(home.logical)].is_null());
            assert_eq!(execution.scratch.frames[0].pc, frame.pc);
        });
    }
}

#[test]
fn interface_native_guard_honors_machine_floor_and_rejects_stale_floor() {
    let cancel = CancellationToken::default();
    let source = r#"
use alloc::buffer::Guard;

pub trait Locker {
    fn lock(self);
}

impl Locker for Guard {
    fn lock(self) {
        self.probe();
    }
}

pub fn make() -> Locker {
    Guard::new()
}

pub fn call_lock(locker: Locker) {
    locker.lock();
}
"#;
    let main = Arc::new(SourceFile::new(
        "compact-interface-native-guard.kgr",
        source,
    ));
    let root = main.id();
    let sources = include_foundation(SourceSnapshot::single_file(main), &cancel).unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let platform = [CORE_PACKAGE_ID, ALLOC_PACKAGE_ID]
        .map(PackageId::new)
        .into();
    let input = CheckedCompilation::from_program(&checked, &cancel)
        .unwrap()
        .with_bundled_platform(&platform);
    let mir = lower_program(&input, &Default::default()).unwrap();
    let mut program = compact_emit::emit(&mir, &cancel).unwrap();
    let probe_row = program
        .modules
        .iter()
        .enumerate()
        .find_map(|(m, module)| {
            module
                .native_imports
                .iter()
                .position(|import| import.instance.declaration.name() == Some("probe"))
                .map(|i| Row {
                    owner: ModuleRef::new(m),
                    index: i as u32,
                })
        })
        .expect("Guard::probe native import");
    let vtable = program
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.vtables)
        .find_map(|vtable| match vtable {
            CompactVTable::Definition(table) if table.targets.len() == 1 => Some(table),
            _ => None,
        })
        .expect("Locker vtable");
    vtable.targets[0] = CompactTarget::Native(probe_row);
    let product = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let (wire, caller) = function(&product, "call_lock");
    let (_, make) = function(&product, "make");
    let pc = product
        .instructions(wire)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::CallInterface)
        .unwrap()
        .start_pc;
    let bindings = Bindings {
        native: Some(Arc::new(
            CompactProviders::core(&cancel).unwrap().into_native(),
        )),
        ..Bindings::default()
    };
    let config =
        JitPreparationConfig::new(JitMode::Eager, Arc::new(ProjectionOnly::default()), false);
    let staged = Published::link_initial(product, bindings, &config, &cancel).unwrap();
    let caller = staged.function_ref(&caller).unwrap();
    let make = staged.bind_named(&make).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let banks = vm.view.revision.function(caller).unwrap().bank_extents;
    let boxed = rooted(vm.run_named(&make, &[], &cancel).unwrap());
    vm.with_execution(banks, &cancel, |execution| {
        execution.enter(caller, &[Argument::Ref(&boxed)]).unwrap();
        let body = execution.image.function(caller).unwrap();
        let frame = execution.publish_site(body.exec_pc(pc), RootSite::Suspended);
        let op = body.instruction(pc);
        execution.scratch.refs[op.a() as usize] = execution.scratch.refs[0];
        let parent = execution.scratch.guard_mark();
        let reply = execution
            .call_interface(frame, body, &op, InterfaceMode::Native(Some(parent)))
            .unwrap();
        assert!(matches!(
            reply,
            InterfaceDispatch::CompletedNative(Reply::Value(Returned::Unit))
        ));
        assert!(execution.scratch.frames[0].plain_caller_return());
        let owner = {
            let receiver = execution.scratch.refs[0];
            // SAFETY: boxed Locker is a live Interface object whose payload is Guard.
            let (_, InterfaceReceiver::Ref(slot)) =
                (unsafe { execution.heap.interface(receiver).unwrap() })
            else {
                panic!("expected reference Guard payload")
            };
            slot
        };
        // SAFETY: Guard is a live Struct with one u64 state word.
        assert_eq!(unsafe { execution.heap.scalars(owner).unwrap()[0] }, 1);
        let vm_owner = GuardOwner::Vm(NonZeroUsize::new(1).unwrap());
        assert!(
            execution
                .guard_at(owner, GuardOperation::Leave, vm_owner, parent)
                .is_err()
        );
        let inner = execution.scratch.guard_mark();
        execution.scratch.guard_floor = inner;
        let stale = execution.call_interface(frame, body, &op, InterfaceMode::Native(Some(parent)));
        assert!(matches!(stale, Err(Fault::InvalidEntry)));
        execution.scratch.guard_floor = parent;
        execution.release_guards_to(parent);
        assert_eq!(unsafe { execution.heap.scalars(owner).unwrap()[0] }, 0);
    });
}
