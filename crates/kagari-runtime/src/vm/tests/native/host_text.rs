use std::{
    slice,
    sync::{Arc, Mutex},
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{program::CompactProgram, verify::VerifiedCompactProgram, word::Opcode};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy,
        },
    },
};
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    api::engine::registration::HostPackage,
    code::{Bindings, LinkError, StagedProgram},
    host::HostError,
    native::{
        binding::{
            NativeBindings, NativeFault, NativeFn, NativeLinkFault, NativeRef,
            host::{HostDeclaration, HostFn, UniqueHost},
            typed,
        },
        bundled::CompactProviders,
    },
    vm::{
        Argument, Fault, RuntimeLimits, Value, Vm,
        native::{NativeCtx, host::HostCtx},
    },
};

use super::{
    assert_idle, compile_with, core_native, declaration, function, native_import, param,
    root_string, verify,
};

const URI: &str = "compact-kernel-native-host-text.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-native-host-text.kgr");

fn policy() -> HostCallPolicy {
    HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow],
        effects: HostFunctionEffects {
            may_trap: true,
            may_call_host_services: true,
            may_mutate_host_state: true,
            ..Default::default()
        },
    }
}

fn write_declaration(owner: &ModuleIdentity, policy: Option<HostCallPolicy>) -> NativeDeclaration {
    let text = Ty::builtin(BuiltinType::String);
    let import = native_import(
        owner,
        "write",
        vec![text.clone()],
        Ty::builtin(BuiltinType::Unit),
    );
    let mut write = declaration(import, vec![param("text", text)]);
    write.function.host_policy = policy;
    write
}

fn write_template(policy: Option<HostCallPolicy>) -> NativeDeclaration {
    write_declaration(SourceFile::new(URI, "").module_identity(), policy)
}

fn compile(policy: Option<HostCallPolicy>, cancel: &CancellationToken) -> CompactProgram {
    compile_with(
        URI,
        SOURCE,
        |identity| ExecutableModule {
            native_declarations: vec![write_declaration(&identity, policy)],
            identity,
            native_storage: vec![],
            host_schemas: vec![],
            host_fields: vec![],
        },
        cancel,
    )
}

fn installed(bindings: NativeBindings) -> Bindings {
    Bindings {
        native: Some(Arc::new(bindings)),
        ..Bindings::default()
    }
}

#[test]
fn host_text_sink_lends_live_text_and_preserves_call_boundaries() {
    let cancel = CancellationToken::default();
    let draft = compile(Some(policy()), &cancel);
    let verified = verify(&draft, &cancel);
    let (_, output) = function(&verified, "output");
    let writes = Arc::new(Mutex::new(String::new()));
    let mut bindings = core_native(&cancel);
    bindings
        .bind_host_text(write_template(Some(policy())), {
            let writes = Arc::clone(&writes);
            let suffix = String::from("\n");
            move |text, cancel| {
                let mut writes = writes.lock().unwrap();
                writes.push_str(text);
                writes.push_str(&suffix);
                match text {
                    "trap" => Err(HostError::new("sink rejected output")),
                    "cancel" => {
                        cancel.cancel();
                        Err(HostError::new("cancellation takes precedence"))
                    }
                    _ => Ok(()),
                }
            }
        })
        .unwrap();
    let linked = StagedProgram::link_with_bindings(verified, installed(bindings), &cancel).unwrap();
    let image = Arc::clone(&linked.image);
    let body = image
        .function(linked.function_ref(&output).unwrap())
        .unwrap();
    let output = linked.bind_named(&output).unwrap();
    drop(linked);
    let mut vm = Vm::dedicated(Arc::clone(&image), RuntimeLimits::default());

    for text in ["trap", "cancel"] {
        let input = root_string(&mut vm, text);
        let token = CancellationToken::default();
        let Err(error) = vm.run_named(&output, &[Argument::Ref(&input)], &token) else {
            panic!("the sink must fail for {text}");
        };
        match (text, error.fault) {
            ("trap", Fault::Native(NativeFault::Host(error))) => {
                assert_eq!(error.message(), "sink rejected output");
            }
            ("cancel", Fault::Cancelled) if EXECUTION_CANCELLATION => {}
            ("cancel", Fault::Native(NativeFault::Host(error))) if !EXECUTION_CANCELLATION => {
                assert_eq!(error.message(), "cancellation takes precedence");
            }
            (_, fault) => panic!("unexpected fault: {fault:?}"),
        }
        let location = error.location.unwrap();
        assert!(location.origin.is_some());
        assert_eq!(body.instruction(location.pc).opcode(), Opcode::CallNative);
        assert_idle(vm.dedicated.as_deref().unwrap());
    }
    // SAFETY: failed runs left no active frames or bank roots.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let input = root_string(&mut vm, "標籤 🌱");
    assert!(matches!(
        vm.run_named(&output, &[Argument::Ref(&input)], &cancel),
        Ok(Value::Unit)
    ));
    assert_idle(vm.dedicated.as_deref().unwrap());
    assert_eq!(*writes.lock().unwrap(), "trap\ncancel\n標籤 🌱\ndone\n");
}

struct Plain;

impl NativeFn for Plain {
    type Args = (&'static str,);
    type Output = ();

    fn call(_: &mut NativeCtx<'_, '_>, _: (NativeRef<'_, str>,)) -> Result<(), NativeFault> {
        panic!("linking must not execute the plain adapter")
    }
}

#[test]
fn host_text_policy_is_selected_by_the_installation() {
    let cancel = CancellationToken::default();
    let draft = compile(Some(policy()), &cancel);
    let import = &draft.modules[draft.root.index()].native_imports[0];
    let authorized = write_template(Some(policy()));
    let failure = |source| LinkError::NativeImport {
        declaration: authorized.declaration.clone(),
        source,
    };
    assert_eq!(
        StagedProgram::link_with_bindings(
            verify(&draft, &cancel),
            installed(core_native(&cancel)),
            &cancel,
        )
        .unwrap_err(),
        failure(NativeLinkFault::Missing),
    );
    let mut plain = core_native(&cancel);
    plain
        .bind_operation(write_template(None), typed::<Plain>())
        .unwrap();
    // Identical ABI, separately authorized as an ordinary callback here.
    StagedProgram::link_with_bindings(verify(&draft, &cancel), installed(plain), &cancel).unwrap();

    let provider = ExecutableModule {
        identity: authorized.declaration.module().clone(),
        native_declarations: vec![authorized.clone()],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        &[provider],
        &cancel,
        |package| {
            package.bind_host_text(&authorized.declaration, |_, _| {
                panic!("link must not execute the sink")
            })
        },
    )
    .unwrap();
    assert!(engine.link(verify(&draft, &cancel), &cancel).is_ok());
    let mut different = policy();
    different.effects.may_mutate_host_state = false;
    for claims in [Some(different), None] {
        // Both are independently valid artifacts with an identical NativeImport.
        let forged = compile(claims, &cancel);
        assert_eq!(
            forged.modules[forged.root.index()]
                .native_imports
                .as_slice(),
            slice::from_ref(import)
        );
        engine.link(verify(&forged, &cancel), &cancel).unwrap();
    }
}

#[test]
fn installation_rejects_unsupported_host_text_passing_and_effects() {
    let mut owned = policy();
    owned.passing[0] = HostPassingStyle::Owned;
    let mut allocating = policy();
    allocating.effects.may_allocate = true;
    let mut suspending = policy();
    suspending.effects.may_suspend = true;
    let mut configuration = owned.clone();
    configuration.effects.may_read_immutable_configuration = true;
    for unsupported in [owned, allocating, suspending, configuration] {
        assert_eq!(
            NativeBindings::default()
                .bind_host_text(write_template(Some(unsupported)), |_, _| Ok(())),
            Err(NativeLinkFault::Unsupported),
        );
    }
}

#[test]
fn compact_native_call_rejects_unique_host_loan_without_mutation_effect() {
    const URI: &str = "compact-kernel-native-host-capability.kgr";
    const SOURCE: &str =
        include_str!("../../../../tests/fixtures/compact-kernel-native-host-capability.kgr");
    fn provider(identity: ModuleIdentity) -> ExecutableModule {
        let id = DefinitionId::root(identity.clone())
            .unwrap()
            .child(DefinitionKind::HostType, "Sink", 0)
            .unwrap();
        let ty = Ty::host(id.clone());
        let import = native_import(
            &identity,
            "use_sink",
            vec![ty.clone()],
            Ty::builtin(BuiltinType::Unit),
        );
        let mut native = declaration(import, vec![param("sink", ty)]);
        native.function.host_policy = Some(HostCallPolicy {
            passing: vec![HostPassingStyle::UniqueBorrow],
            effects: HostFunctionEffects::default(),
        });
        ExecutableModule {
            identity,
            native_declarations: vec![native],
            native_storage: vec![],
            host_schemas: vec![TypeDeclaration {
                declaration: id,
                definition: TypeDef {
                    name: "Sink".into(),
                    kind: TypeDefKind::Host(HostTypePolicy {
                        ownership: HostTypeOwnership::HostRoot,
                        reflection: HostReflectionPolicy::Hidden,
                    }),
                    generic_params: vec![],
                    bounds: vec![],
                    fields: vec![],
                    variants: vec![],
                },
            }],
            host_fields: vec![],
        }
    }

    let cancel = CancellationToken::default();
    let draft = compile_with(URI, SOURCE, provider, &cancel);
    let owner = draft.modules[draft.root.index()].identity.clone();
    VerifiedCompactProgram::new(draft, &cancel).unwrap();

    struct Sink;

    impl HostDeclaration for Sink {
        fn declaration() -> DefinitionId {
            provider(SourceFile::new(URI, SOURCE).module_identity().clone())
                .host_schemas
                .remove(0)
                .declaration
        }
    }

    impl HostFn for Sink {
        type Args = (UniqueHost<Sink, i32>,);
        type Output = ();

        fn call<'call>(
            _: &mut HostCtx<'_, 'call, '_>,
            _: (NativeRef<'call, UniqueHost<Sink, i32>>,),
        ) -> Result<(), NativeFault> {
            panic!("installation must reject the missing mutation right");
        }
    }
    let request = provider(owner).native_declarations.remove(0);
    assert_eq!(
        NativeBindings::default().bind_host::<Sink>(request, None),
        Err(NativeLinkFault::Unsupported)
    );
}
