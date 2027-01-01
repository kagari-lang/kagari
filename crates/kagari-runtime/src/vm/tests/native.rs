mod applications;
mod host_text;
mod injection;
mod option;
mod ownership;
mod policy;
mod reentry;
mod slices;

#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
use std::thread;
use std::{assert_matches, cell::Cell, slice, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::{AdmissionMode, admit},
    patch::Patch,
    program::{CompactProgram, contract::Native},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{Opcode, Operands, ResultSlot, encode},
};

use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_changes,
    },
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    exec_types::ConcreteFunctionIdentity,
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use rstest::rstest;

use crate::{
    api::{
        compact_fixture::{compile_fixture, fixture_view, foundation},
        engine::registration::HostPackage,
    },
    code::{Bindings, LinkError, Published, tests::patch},
    heap::GcHeap,
    native::{
        binding::{NativeFault, NativeFn, NativeLinkFault, NativeRef, Script, typed},
        bundled::CompactProviders,
    },
    vm::{
        Argument, CallFrame, Execution, Fault, FaultOrigin, RuntimeLimits, Scratch, Value, Vm,
        backtrace::ErrorTrace, native::NativeCtx, publication::SharedProgram,
    },
};

use super::{assert_idle, core_native, function, interpolation::root_string};
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
use crate::debugger::{
    Breakpoint, DebugCommand, DebugError, DebugEvent, InspectQuery, InspectReply, Page, StopReason,
};

const URI: &str = "compact-kernel-native.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-native.kgr");
const REENTRY_URI: &str = "compact-kernel-native-reentry.kgr";
const REENTRY_SOURCE: &str =
    include_str!("../../../tests/fixtures/compact-kernel-native-reentry.kgr");

struct Mix;

impl NativeFn for Mix {
    type Args = (i32, i32);
    type Output = i32;

    fn call(cx: &mut NativeCtx<'_, '_>, (left, right): Self::Args) -> Result<i32, NativeFault> {
        if left == -10 {
            cx.cancel().cancel();
            return Err(NativeFault::Failed("cancelled provider"));
        }
        left.checked_mul(10)
            .and_then(|left| left.checked_add(right))
            .ok_or(NativeFault::Failed("mix overflow"))
    }
}

struct WrongMix;

impl NativeFn for WrongMix {
    type Args = (i32, u32);
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, _: Self::Args) -> Result<i32, NativeFault> {
        panic!("this adapter must never execute")
    }
}

struct Label;

impl NativeFn for Label {
    type Args = (i32, &'static str, i32, &'static str);
    type Output = String;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (value, prefix, next, suffix): (i32, NativeRef<'call, str>, i32, NativeRef<'call, str>),
    ) -> Result<String, NativeFault> {
        Ok(format!(
            "{}: {value}/{next}{}",
            cx.string(&prefix)?,
            cx.string(&suffix)?
        ))
    }
}

fn native_import(module: &ModuleIdentity, name: &str, params: Vec<Ty>, result: Ty) -> Native {
    let declaration: DefinitionId = binding_id(module, name).unwrap();
    Native {
        instance: ConcreteFunctionIdentity {
            declaration: declaration.clone(),
            arguments: vec![],
            generated: None,
        },
        access: Visibility::Private,
        signature: Signature { params, result },
        receiver_access: None,
        result_adapter: None,
        callbacks: vec![],
    }
}

fn expected(module: &ModuleIdentity) -> [Native; 2] {
    let i32_ty = Ty::builtin(BuiltinType::I32);
    [
        native_import(module, "mix", vec![i32_ty.clone(); 2], i32_ty.clone()),
        native_import(
            module,
            "label",
            vec![
                i32_ty.clone(),
                Ty::builtin(BuiltinType::String),
                i32_ty,
                Ty::builtin(BuiltinType::String),
            ],
            Ty::builtin(BuiltinType::String),
        ),
    ]
}

fn fixture_declarations(owner: &ModuleIdentity) -> [NativeDeclaration; 2] {
    provider(owner.clone())
        .native_declarations
        .try_into()
        .unwrap()
}

fn bound<M: NativeFn>(
    [mix, label]: [NativeDeclaration; 2],
    cancel: &CancellationToken,
) -> Bindings {
    let mut bindings = core_native(cancel);
    bindings.bind_operation(mix, typed::<M>()).unwrap();
    bindings.bind_operation(label, typed::<Label>()).unwrap();

    Bindings {
        native: Some(Arc::new(bindings)),
        ..Bindings::default()
    }
}

fn declaration(import: Native, params: Vec<Param>) -> NativeDeclaration {
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: import.instance.declaration.name().unwrap().to_owned(),
                params,
                generic_params: vec![],
                bounds: vec![],
                return_type: import.signature.result,
            },
            implementation: CallableImplementation::Native(import.instance.declaration.clone()),
            host_policy: None,
            method_policy: Default::default(),
        },
        declaration: import.instance.declaration,
        callable_requirements: vec![],
        concrete_result: None,
    }
}

fn param(name: &str, ty: Ty) -> Param {
    Param {
        name: name.into(),
        ty,
        mutable: false,
    }
}

fn provider(identity: ModuleIdentity) -> ExecutableModule {
    let [mix, label] = expected(&identity);
    let i32_ty = Ty::builtin(BuiltinType::I32);
    ExecutableModule {
        identity,
        native_declarations: vec![
            declaration(
                mix,
                vec![
                    param("left", i32_ty.clone()),
                    param("right", i32_ty.clone()),
                ],
            ),
            declaration(
                label,
                vec![
                    param("value", i32_ty.clone()),
                    param("prefix", Ty::builtin(BuiltinType::String)),
                    param("next", i32_ty),
                    param("suffix", Ty::builtin(BuiltinType::String)),
                ],
            ),
        ],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn compile(source: &str, cancel: &CancellationToken) -> CompactProgram {
    compile_with(URI, source, provider, cancel)
}

fn compile_with(
    uri: &str,
    source: &str,
    provider: impl FnOnce(ModuleIdentity) -> ExecutableModule,
    cancel: &CancellationToken,
) -> CompactProgram {
    compile_file(SourceFile::new(uri, source), provider, cancel)
}

fn compile_file(
    file: SourceFile,
    provider: impl FnOnce(ModuleIdentity) -> ExecutableModule,
    cancel: &CancellationToken,
) -> CompactProgram {
    let provider = provider(file.module_identity().clone());
    let draft = compile_fixture(file, Some(&provider), &[], cancel);
    wire::decode(&wire::encode(&draft, cancel).unwrap(), cancel).unwrap()
}

fn provider_edit(
    base: &Published,
    uri: &str,
    source: &str,
    changed: &str,
    provider: impl FnOnce(ModuleIdentity) -> ExecutableModule,
    cancel: &CancellationToken,
) -> Patch {
    let view = |text: &str| {
        let file = SourceFile::new(uri, text);
        (
            file.id(),
            fixture_view(file, |module| foundation(module, &[]), cancel),
        )
    };
    let (root, old) = view(source);
    let checked = old.check_program(root, cancel).unwrap();
    let provider = provider(SourceFile::new(uri, source).module_identity().clone());
    let baseline = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&provider.identity, &provider)],
        cancel,
    )
    .unwrap()
    .baseline(cancel)
    .unwrap();
    let (root, next) = view(changed);
    let (updated, changes) = next.check_update(root, &checked, cancel).unwrap();
    let input = CheckedCompilation::for_changes(&updated, &baseline, &changes, cancel).unwrap();
    let options = MirLoweringOptions::default();
    let directory = base.directory().unwrap();
    let mir = lower_changes(&input, &options, directory, &changes).unwrap();
    emit_patch(&mir, directory, options.optimization.level, cancel)
        .unwrap()
        .patch
}

fn verify(draft: &CompactProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    VerifiedCompactProgram::new(draft.clone(), cancel).unwrap()
}

#[test]
fn one_provider_installation_links_independent_source_free_artifacts() {
    let cancel = CancellationToken::default();
    let source = SourceFile::new(URI, SOURCE);
    let provider = provider(source.module_identity().clone());
    let [mix, label] = provider.native_declarations.as_slice() else {
        unreachable!();
    };
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            package.bind_native(&mix.declaration, typed::<Mix>())?;
            package.bind_native(&label.declaration, typed::<Label>())
        },
    )
    .unwrap();

    let prepare = |source: &str| {
        engine
            .link(verify(&compile(source, &cancel), &cancel), &cancel)
            .unwrap()
    };
    let first = prepare(SOURCE);
    let second = prepare(&SOURCE.replace("    4", "    7"));
    for (program, expected) in [(&first, -16), (&second, -13)] {
        let run = program.bind::<(i32,), i32>("run").unwrap();
        assert_eq!(
            program
                .runtime(RuntimeLimits::default())
                .call_with_cancel(run, (-2,), &cancel)
                .unwrap(),
            expected
        );
    }
}

#[test]
fn source_free_native_admission_precedes_execution_and_returns_a_protected_string() {
    let cancel = CancellationToken::default();
    let draft = compile(SOURCE, &cancel);
    let expected = fixture_declarations(&draft.modules[draft.root.index()].identity);
    let [mix, _] = &expected;
    let failure = |source| LinkError::NativeImport {
        declaration: mix.declaration.clone(),
        source,
    };
    let mut rejected = core_native(&cancel);
    assert_eq!(
        rejected.bind_operation(mix.clone(), typed::<WrongMix>()),
        Err(NativeLinkFault::Mismatch),
    );
    let mut wrong_binding = expected.clone();
    wrong_binding[0].function.implementation =
        CallableImplementation::Native(binding_id(mix.declaration.module(), "other").unwrap());
    assert_eq!(
        Published::link_with_bindings(
            verify(&draft, &cancel),
            bound::<Mix>(wrong_binding, &cancel),
            &cancel
        )
        .unwrap_err(),
        failure(NativeLinkFault::Missing),
    );
    assert_eq!(
        Published::link_with_bindings(
            verify(&draft, &cancel),
            Bindings {
                native: Some(Arc::new(rejected)),
                ..Bindings::default()
            },
            &cancel,
        )
        .unwrap_err(),
        failure(NativeLinkFault::Missing),
    );

    let verified = verify(&draft, &cancel);
    let [run, text] = ["run", "text"].map(|name| function(&verified, name).1);
    let linked =
        Published::link_with_bindings(verified, bound::<Mix>(expected, &cancel), &cancel).unwrap();
    let run_body = linked
        .revision
        .function(linked.function_ref(&run).unwrap())
        .unwrap();
    let run = linked.bind_named(&run).unwrap();
    let text = linked.function_ref(&text).unwrap();
    let mut vm = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    let Err(error) = vm.run_named(&run, &[Argument::Scalar((-10_i64) as u64)], &cancel) else {
        panic!("the Native provider must fail");
    };
    if EXECUTION_CANCELLATION {
        assert!(matches!(error.fault, Fault::Cancelled));
    } else {
        assert!(matches!(
            error.fault,
            Fault::Native(NativeFault::Failed("cancelled provider"))
        ));
    }
    assert!(cancel.check().is_err());
    let location = error.location.unwrap();
    assert!(location.origin.is_some());
    assert_eq!(
        run_body.instruction(location.pc).opcode(),
        Opcode::CallNative
    );
    let cancel = CancellationToken::default();
    assert!(matches!(
        vm.run_named(&run, &[Argument::Scalar(8)], &cancel),
        Ok(Value::Scalar(84))
    ));

    let prefix = root_string(&mut vm, "標籤");
    let mut collected = Vec::new();
    let mut collect = |heap: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, op| {
        if matches!(op, Opcode::CallNative | Opcode::ReturnRef) {
            // SAFETY: the executing banks own all live edges. On these paths
            // they protect the input across the adapter and then its result.
            unsafe { heap.collect(&scratch.refs) }.unwrap();
            collected.push(op);
        }
    };
    let mut scratch = Scratch::default();
    let mut execution = Execution {
        actor_data: &mut Default::default(),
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
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut collect),
    };
    execution
        .enter(text, &[Argument::Scalar(42), Argument::Ref(&prefix)])
        .unwrap();
    drop(prefix);
    let value = execution.run_loop(&mut FaultOrigin::Instruction).unwrap();
    drop(execution);
    assert_eq!(collected, [Opcode::CallNative, Opcode::ReturnRef]);
    assert_idle(&scratch);
    let Value::Ref(result) = value else {
        panic!("expected a managed String");
    };
    assert_eq!(result.ty(), &Ty::builtin(BuiltinType::String));
    // SAFETY: the call is finished, and the result's actor root remains live.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let slot = vm.heap.root_slot(result.root()).unwrap();
    // SAFETY: the live actor root resolved this slot in the current heap.
    assert_eq!(unsafe { vm.heap.string(slot) }.unwrap(), "標籤: 42/43!");
}

#[test]
fn ordinary_native_words_require_exact_local_import_and_call_carriers() {
    let cancel = CancellationToken::default();
    let draft = compile(SOURCE, &cancel);
    let verified = verify(&draft, &cancel);
    let (run, _) = function(&verified, "run");
    let code = verified.instructions(run).unwrap();
    let site = code
        .iter()
        .find(|instruction| instruction.opcode == Opcode::CallNative)
        .unwrap();
    let Operands::CallNative {
        ref_base,
        scalar_base,
        result,
        import,
    } = site.operands
    else {
        panic!("expected ordinary Native operands");
    };
    let reject = |forged: CompactProgram, expected| {
        let forged = wire::decode(&wire::encode(&forged, &cancel).unwrap(), &cancel).unwrap();
        assert_matches!(
            VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
            VerifyError::InvalidProduct { reason: actual, .. } if actual == expected
        );
    };
    for (import, result, expected) in [
        (u32::from(u16::MAX), result, "ordinary native call import"),
        (
            import,
            ResultSlot::Unit,
            "native call result does not match signature",
        ),
    ] {
        let mut forged = draft.clone();
        let words = encode(
            Opcode::CallNative,
            Operands::CallNative {
                ref_base,
                scalar_base,
                result,
                import,
            },
        )
        .unwrap();
        forged.functions[run.index()].words[site.start_pc..site.next_pc]
            .copy_from_slice(words.as_words());
        reject(forged, expected);
    }

    let staging = code
        .iter()
        .rev()
        .find(|op| op.start_pc < site.start_pc && op.opcode == Opcode::MoveToOutScalar)
        .unwrap();
    let Operands::Ab { b: source, .. } = staging.operands else {
        panic!("expected staging copy");
    };
    let words = encode(
        Opcode::MoveScalar,
        Operands::Ab {
            a: source,
            b: source,
        },
    )
    .unwrap();
    let mut forged = draft;
    forged.functions[run.index()].words[staging.start_pc..staging.next_pc]
        .copy_from_slice(words.as_words());
    reject(forged, "uninitialized or mistyped native call argument");
}

#[rstest]
#[case::eager(AdmissionMode::Debuggable)]
#[case::lazy(AdmissionMode::Execution)]
fn retained_native_site_uses_its_exact_import_after_the_last_current_call_disappears(
    #[case] mode: AdmissionMode,
) {
    let cancel = CancellationToken::default();
    let draft = compile(SOURCE, &cancel);
    let execution_only = matches!(mode, AdmissionMode::Execution);
    let verified = admit(&wire::encode(&draft, &cancel).unwrap(), &[], mode, &cancel).unwrap();
    let [make, invoke, run, text] =
        ["make", "invoke", "run", "text"].map(|name| function(&verified, name).1);
    let owner = &draft.modules[draft.root.index()].identity;
    let original_import = expected(owner)[0].clone();
    thread_local! {
        static TRACE: Cell<Option<ErrorTrace>> = const { Cell::new(None) };
    }

    struct CaptureMix;

    impl NativeFn for CaptureMix {
        type Args = (i32, i32);
        type Output = i32;

        fn call(cx: &mut NativeCtx<'_, '_>, args: Self::Args) -> Result<i32, NativeFault> {
            TRACE.set(Some(cx.capture_backtrace()?));
            Mix::call(cx, args)
        }
    }

    let first = Published::link_with_bindings(
        verified,
        bound::<CaptureMix>(fixture_declarations(owner), &cancel),
        &cancel,
    )
    .unwrap();
    let [make, invoke, run, text] =
        [make, invoke, run, text].map(|id| first.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(first));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let Value::Ref(retained) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected exact closure");
    };
    let call = |vm: &mut Vm| {
        vm.run_named(
            &invoke,
            &[Argument::Ref(&retained), Argument::Scalar(5)],
            &cancel,
        )
    };
    assert!(matches!(call(&mut vm), Ok(Value::Scalar(54))));

    let source = SOURCE
        .replace("mix(left, bias())", "left + bias()")
        .replace("    4", "    7")
        // Replace the caller too so one trace spans two source versions.
        .replace("f(left)", "f(left + 0)");
    let before = shared.snapshot();
    let caller = before
        .function(before.resolve_named(&invoke).unwrap())
        .unwrap();
    let lazy = caller.symbols.image.lazy_diagnostics.as_ref();
    assert_eq!(lazy.is_some(), execution_only);
    let base = shared.committed();
    let patch = provider_edit(&base, URI, SOURCE, &source, provider, &cancel);
    let part = patch
        .modules
        .iter()
        .find(|part| &part.module.identity == owner)
        .unwrap();
    assert!(!part.import_refs.contains(&original_import.instance));
    assert!(!part.module.native_imports.contains(&original_import));
    let successor = patch::prepare(&base, &patch, &cancel).unwrap();
    assert!(
        successor
            .next
            .directory()
            .unwrap()
            .has_import(owner, &original_import.instance)
    );
    shared.publish(successor).unwrap();
    let Value::Scalar(retained_result) = call(&mut vm).unwrap() else {
        panic!("expected the scalar from the retained closure");
    };
    assert_eq!(retained_result, 57);
    // Resolve only after the callback returned. The retained closure and its
    // caller have the same URI but belong to different source versions.
    let trace = TRACE.take().unwrap();
    assert!(lazy.is_none_or(|map| !map.is_materialized()));
    let [closure, caller] = trace.frames() else {
        panic!("expected the retained closure and current invoke frame")
    };
    assert!(lazy.is_none_or(|map| map.is_materialized()));
    assert_eq!(trace.omitted_frames(), 0);
    assert_eq!(closure.image_id(), before.image_id());
    assert_eq!(caller.image_id(), shared.snapshot().image_id());
    assert_ne!(closure.image_id(), caller.image_id());
    assert_eq!(caller.function().declaration.name(), Some("invoke"));
    let [old, new] = [closure, caller].map(|frame| frame.source().unwrap());
    assert_eq!(old.uri(), new.uri());
    assert_ne!(old.fingerprint(), new.fingerprint());
    assert_eq!(
        &SOURCE[old.span().start as usize..old.span().end as usize],
        "mix(left, bias())"
    );
    assert!(matches!(
        vm.run_named(&run, &[Argument::Scalar(5)], &cancel),
        Ok(Value::Scalar(12))
    ));
    let prefix = root_string(&mut vm, "native");
    assert!(matches!(
        vm.run_named(
            &text,
            &[Argument::Scalar(5), Argument::Ref(&prefix)],
            &cancel
        ),
        Ok(Value::Ref(_))
    ));
}

struct Drive;

type Counter = Script<(i32,), i32>;

impl NativeFn for Drive {
    type Args = (&'static str, Counter, i32);
    type Output = String;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (prefix, callback, offset): (NativeRef<'call, str>, NativeRef<'call, Counter>, i32),
    ) -> Result<String, NativeFault> {
        let first = cx.call_script(&callback, &[Argument::Scalar((-1_i64) as u64)]);
        assert!(
            matches!(first, Err(error) if matches!(error.fault, Fault::Overflow) && error.location.is_some())
        );
        let again = cx.call_script(&callback, &[Argument::Scalar((-1_i64) as u64)]);
        assert!(matches!(again, Err(error) if matches!(error.fault, Fault::StaticFailed { .. })));
        let Ok(Value::Scalar(result)) = cx.call_script(&callback, &[Argument::Scalar(2)]) else {
            panic!("a sibling invocation should still use the original callback and captures");
        };
        Ok(format!("{}: {offset}+2={result}", cx.string(&prefix)?))
    }
}

fn drive_import(owner: &ModuleIdentity) -> Native {
    let int = Ty::builtin(BuiltinType::I32);
    let string = Ty::builtin(BuiltinType::String);
    let callback = Ty::new(TyKind::Function {
        params: vec![int.clone()],
        result: Box::new(int.clone()),
    });
    native_import(owner, "drive", vec![string.clone(), callback, int], string)
}

fn reentry_provider(identity: ModuleIdentity) -> ExecutableModule {
    let import = drive_import(&identity);
    let params = ["prefix", "callback", "offset"]
        .into_iter()
        .zip(import.signature.params.iter().cloned())
        .map(|(name, ty)| param(name, ty))
        .collect();
    ExecutableModule {
        identity,
        native_declarations: vec![declaration(import, params)],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn link_reentry<const N: usize>(
    names: [&str; N],
    cancel: &CancellationToken,
) -> (Published, [ConcreteFunctionIdentity; N]) {
    let draft = compile_with(REENTRY_URI, REENTRY_SOURCE, reentry_provider, cancel);
    let mut bindings = core_native(cancel);
    let owner = draft.modules[draft.root.index()].identity.clone();
    let authorized = reentry_provider(owner).native_declarations.pop().unwrap();
    bindings
        .bind_operation(authorized, typed::<Drive>())
        .unwrap();
    let verified = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let entries = names.map(|name| function(&verified, name).1);
    let linked = Published::link_with_bindings(
        verified,
        Bindings {
            native: Some(Arc::new(bindings)),
            ..Bindings::default()
        },
        cancel,
    )
    .unwrap();
    (linked, entries)
}

#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
#[rstest]
#[case::skip_sibling_callbacks(false)]
#[case::pre_cleanup_traps(true)]
fn debugger_reentry_distinguishes_siblings_and_nested_initializer_failures(#[case] traps: bool) {
    let cancel = CancellationToken::default();
    let (linked, [run, dive]) = link_reentry(["run", "dive"], &cancel);
    let run = linked.bind_named(&run).unwrap();
    let site = Breakpoint {
        image_id: linked.revision.image_id(),
        body_index: linked
            .revision
            .body_index(linked.function_ref(&dive).unwrap())
            .unwrap()
            .index(),
        pc: 0,
    };
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(if traps {
            DebugCommand::SetBreakOnTrap(true)
        } else {
            DebugCommand::SetBreakpoints(vec![site])
        })
        .unwrap();
    let worker = thread::spawn(move || {
        let Value::Ref(result) = vm.run_named(&run, &[], &cancel).unwrap() else {
            panic!()
        };
        let slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: the recovered initializer returned a rooted String.
        assert_eq!(unsafe { vm.heap.string(slot) }.unwrap(), "outer: 40+2=42");
    });
    let mut first = None;
    for expected in if traps {
        ["overflow", "dive"]
    } else {
        ["dive", "dispatch"]
    } {
        let DebugEvent::Stopped { id, reason, .. } = endpoint.recv().unwrap() else {
            panic!()
        };
        let InspectReply::Stack { frames, .. } = endpoint
            .inspect(
                id,
                InspectQuery::Stack(Page {
                    start: 0,
                    count: 128,
                }),
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(frames[0].function, expected);
        let outer = frames
            .iter()
            .find(|frame| frame.function == "dispatch")
            .unwrap();
        if let Some(first) = first {
            assert_eq!(first, outer.activation);
        } else {
            first = Some(outer.activation);
        }
        if traps {
            assert_eq!(reason, StopReason::Trap);
            assert!(frames.len() > 64);
            endpoint.send(DebugCommand::Continue(id)).unwrap();
        } else if expected == "dive" {
            assert_eq!(reason, StopReason::Breakpoint);
            endpoint.send(DebugCommand::SetBreakpoints(vec![])).unwrap();
            endpoint.send(DebugCommand::StepOut(id)).unwrap();
        } else {
            // The first callback trapped. Neither subsequent callback is its ancestor.
            assert_eq!(reason, StopReason::Step);
            endpoint.send(DebugCommand::Continue(id)).unwrap();
        }
    }
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    worker.join().unwrap();
}

#[test]
fn native_reentry_preserves_outer_banks_and_initializer_after_a_nested_trap() {
    let cancel = CancellationToken::default();
    let (linked, [run, broken]) = link_reentry(["run", "broken"], &cancel);
    let run = linked.function_ref(&run).unwrap();
    let broken = linked.bind_named(&broken).unwrap();
    let mut vm = Vm::dedicated(linked.revision.clone(), RuntimeLimits::default());
    vm.adopt().unwrap();
    let mut outer_banks = None;
    let mut collected = false;
    let mut observe = |heap: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, op| {
        if op == Opcode::CallNative {
            assert_eq!(scratch.reentry_depth, 0);
            outer_banks = Some([scratch.refs.capacity(), scratch.scalars.capacity()]);
        } else if scratch.frames.len() > 50 && !collected {
            let [refs, scalars] = outer_banks.unwrap();
            assert!(scratch.refs.capacity() > refs && scratch.scalars.capacity() > scalars);
            assert_eq!(scratch.reentry_depth, 1);
            // SAFETY: the active banks include both the suspended Native's
            // outgoing roots and the currently running callback frames.
            unsafe { heap.collect(&scratch.refs) }.unwrap();
            collected = true;
        }
    };
    let mut scratch = Scratch::default();
    let result = Execution {
        actor_data: &mut Default::default(),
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
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut observe),
    }
    .run(run, &[])
    .unwrap();
    assert!(collected);
    assert_idle(&scratch);
    let Value::Ref(result) = result else {
        panic!("expected the recovered initializer's String");
    };
    let result = vm.heap.root_slot(result.root()).unwrap();
    // SAFETY: the actor root above is live for this shared read.
    assert_eq!(unsafe { vm.heap.string(result) }.unwrap(), "outer: 40+2=42");
    let Err(error) = vm.run_named(&broken, &[], &cancel) else {
        panic!("inner initializer must remain failed");
    };
    assert!(matches!(error.fault, Fault::StaticFailed { .. }));
}

#[test]
fn native_reentry_selects_a_retained_closure_but_its_inner_call_uses_current_code() {
    let cancel = CancellationToken::default();
    let (linked, [make, dispatch]) = link_reentry(["make", "dispatch"], &cancel);
    let [make, dispatch] = [make, dispatch].map(|entry| linked.bind_named(&entry).unwrap());
    let shared = Arc::new(SharedProgram::new(linked));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let prefix = root_string(&mut vm, "old");
    let offset = Argument::Scalar(40);
    let Ok(Value::Ref(callback)) = vm.run_named(&make, &[Argument::Ref(&prefix), offset], &cancel)
    else {
        panic!("expected a callable from the first image");
    };

    let next = REENTRY_SOURCE
        .replace("    0\n", "    3\n")
        .replace("step + offset + bias()", "step + offset + bias() + 100");
    let base = shared.committed();
    let patch = provider_edit(
        &base,
        REENTRY_URI,
        REENTRY_SOURCE,
        &next,
        reentry_provider,
        &cancel,
    );
    let successor = patch::prepare(&base, &patch, &cancel).unwrap();
    shared.publish(successor).unwrap();

    let run = |vm: &mut Vm, prefix, callback| {
        let args = [Argument::Ref(prefix), Argument::Ref(callback), offset];
        let Ok(Value::Ref(result)) = vm.run_named(&dispatch, &args, &cancel) else {
            panic!("expected the callback result");
        };
        let result_slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: the result is a live String rooted in this actor.
        unsafe { vm.heap.string(result_slot) }.unwrap().to_owned()
    };
    assert_eq!(run(&mut vm, &prefix, &callback), "old: 40+2=45");

    let mut new_actor = Vm::actor(shared, RuntimeLimits::default());
    let prefix = root_string(&mut new_actor, "new");
    let Ok(Value::Ref(callback)) =
        new_actor.run_named(&make, &[Argument::Ref(&prefix), offset], &cancel)
    else {
        panic!("expected a callable from the current image");
    };
    assert_eq!(run(&mut new_actor, &prefix, &callback), "new: 40+2=145");
}
