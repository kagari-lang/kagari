use crate::{
    authored_standard::{self, Provider},
    test_library,
    tests::{
        execution::native_boundary::support::round_trip_program, support::bytecode::load_bytecode,
    },
};
use kagari_runtime::{
    Runtime,
    module::entry::ProgramEntry,
    native::{
        builder::ModuleBuilder,
        declarations::{CallableRequirement, MethodDecl},
        module::NativeModule,
        payload::{
            Opaque,
            managed::{Managed, ManagedStorage},
        },
        typed::NativeContext,
        types::Type,
        value_handle::ScriptValue,
    },
};

use kagari_bytecode::{
    artifact::KbcArtifact,
    instruction::{BytecodeInstruction, CallTarget, NativeImportId},
    program::{BytecodeProgram, verify_program},
    verifier::BytecodeVerificationError,
};
use kagari_common::identity::{
    ModuleIdentity, PackageId, map::DefinitionContext, metadata::DefinitionMetadata,
    table::DefinitionId,
};
use kagari_core_source::assemble;
use kagari_source::source_database::ImportDefaults;
use kagari_source::{package::PackageEnvironment, source::SourceFile};
use kagari_std_source::LIBRARY;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use rstest::rstest;
use std::sync::Arc;

const CELL_PROVIDER: &str =
    include_str!("../../../../tests/fixtures/native/native-artifact-cell-provider.kgr");
type Cell = Opaque<Managed<()>>;

fn cell_module() -> NativeModule {
    let mut module = ModuleBuilder::new("witness::cell", test_library::catalog()).unwrap();
    let mut declaration = module.define_type("Cell").unwrap();
    let parameter = declaration.type_parameter("T").unwrap();
    let mut storage = ManagedStorage::<()>::new();
    let token = storage
        .field::<ScriptValue>("value", parameter.ty())
        .unwrap();
    declaration.native_storage(storage.finish()).unwrap();
    let cell = declaration.finish().unwrap();
    let equality = test_library::trait_ref("PartialEq");
    module
        .implement(cell, |implementation| {
            let receiver = implementation.receiver();
            let item = implementation.parameter("T")?.ty();
            implementation.inherent_impl(|methods| {
                let new = methods.define_method(
                    MethodDecl::static_method("new")
                        .parameter("value", item.clone())
                        .returns(receiver),
                )?;
                let field = token.clone();
                methods.bind(
                    new,
                    move |cx: &mut NativeContext<'_>, (value,): (ScriptValue,)| {
                        let ty = cx.result_native_type::<Managed<()>>()?;
                        let field = ty.bind_field(cx.runtime_mut(), &field)?;
                        let mut builder = ty.build(())?;
                        builder.set(cx, &field, value)?;
                        builder.finish(cx)
                    },
                )?;
                let set = methods
                    .define_method(MethodDecl::instance("set").parameter("value", item.clone()))?;
                let field = token.clone();
                methods.bind(
                    set,
                    move |cx: &mut NativeContext<'_>, cell: Cell, (value,): (ScriptValue,)| {
                        let field = cell.native_type().bind_field(cx.runtime_mut(), &field)?;
                        cell.set(cx, &field, value)
                    },
                )?;
                let get =
                    methods.define_method(MethodDecl::instance("get").returns(item.clone()))?;
                let field = token.clone();
                methods.bind(
                    get,
                    move |cx: &mut NativeContext<'_>, cell: Cell, (): ()| {
                        let field = cell.native_type().bind_field(cx.runtime_mut(), &field)?;
                        cell.get(cx, &field)
                    },
                )?;
                let contains = methods.define_method(
                    MethodDecl::instance("contains")
                        .parameter("item", item.clone())
                        .returns(Type::bool()),
                )?;
                let selected = methods.method(&contains, |signature| {
                    signature.bound(item.clone(), equality.apply([])?)?;
                    signature.requires(CallableRequirement::method(item, equality.method("eq")?)?)
                })?;
                methods.bind(
                    contains,
                    move |cx: &mut NativeContext<'_>, cell: Cell, (item,): (ScriptValue,)| {
                        let field = cell.native_type().bind_field(cx.runtime_mut(), &token)?;
                        let value = cell.get(cx, &field)?;
                        let eq =
                            cx.selected_method::<(ScriptValue, ScriptValue), bool>(&selected)?;
                        eq.call(cx, (value, item))
                    },
                )
            })
        })
        .unwrap();
    module.finish().unwrap()
}

fn fixture(
    dependency_source: &str,
    provider: Option<Provider<'_>>,
) -> DefinitionMetadata<BytecodeProgram> {
    let providers = provider.as_slice();
    let (input, root) = authored_standard::capture_authored(
        "root.kgr",
        include_str!("../../../../tests/fixtures/execution/dependency-root.kgr"),
        false,
        providers,
    );
    let dependency = Arc::new(
        SourceFile::new_in_module(
            "dependency.kgr",
            dependency_source,
            ModuleIdentity {
                package: PackageId("pkg".into()),
                path: vec!["dependency".into()],
            },
        )
        .unwrap(),
    );
    let package = dependency.module_identity().package.clone();
    let mut scopes = input.packages().scopes().clone();
    let scope = scopes.entry(package.clone()).or_default();
    for (module, _) in providers {
        let provider = &module.declaration().identity.package;
        scope
            .dependency_aliases
            .insert(provider.0.clone(), provider.clone());
    }
    let client = &input.file(root).unwrap().module_identity().package;
    scopes
        .get_mut(client)
        .unwrap()
        .dependency_aliases
        .insert("pkg".into(), package.clone());
    let packages = PackageEnvironment::from_projection(scopes).unwrap();
    let input = assemble(
        input.with_packages(packages),
        [dependency],
        [ImportDefaults {
            importers: &[package.clone()].into(),
            aliases: &LIBRARY.aliases(),
            prelude: LIBRARY.offered_preludes().next().as_ref(),
        }],
        &Default::default(),
    )
    .unwrap();
    authored_standard::compile_capture(
        input,
        root,
        &authored_standard::STANDARD,
        providers,
        &Default::default(),
        &Default::default(),
    )
    .into_unverified()
}

fn cell_runtime(module: &NativeModule) -> Runtime {
    let mut runtime = authored_standard::STANDARD.runtime(Default::default());
    module.install(&mut runtime).unwrap();
    runtime
}

fn assert_answer(runtime: &mut Runtime, program: DefinitionMetadata<BytecodeProgram>) {
    let installed = load_bytecode(runtime, "native-import-control", program).unwrap();
    let selected = runtime.select_program(&installed).unwrap();
    assert_eq!(
        runtime
            .execute_module(&selected, ProgramEntry::Main, runtime.execution_options())
            .unwrap()
            .return_value
            .as_i32(),
        Some(42)
    );
}

#[test]
fn direct_native_imports_run_from_source_and_decoded_artifacts() {
    let program = fixture(
        include_str!("../../../../tests/fixtures/native/direct-native-imports-dependency.kgr"),
        None,
    );
    let context = DefinitionContext::new().unwrap();
    let (definitions, program) = program
        .import_into(&context, &Default::default())
        .unwrap()
        .into_parts();
    let imports = &program
        .modules
        .iter()
        .find(|module| module.identity.path == ["dependency"])
        .unwrap()
        .native_imports;
    for expected in ["is_empty", "len"] {
        let import = imports
            .iter()
            .find(|import| {
                definitions
                    .resolve(import.binding)
                    .unwrap()
                    .last()
                    .is_some_and(|part| part.name == expected)
            })
            .unwrap_or_else(|| panic!("missing {expected}"));
        assert_eq!(
            import.signature.params,
            [Ty::Array(Box::new(Ty::Builtin(BuiltinType::I32)))]
        );
    }
    assert!(
        imports
            .iter()
            .all(|import| import.structurally_valid(&definitions))
    );
    let decoded = round_trip_program(
        DefinitionMetadata::checked(definitions.clone(), program.clone(), &Default::default())
            .unwrap(),
    );
    for program in [
        DefinitionMetadata::checked(definitions.clone(), program, &Default::default()).unwrap(),
        decoded,
    ] {
        let mut runtime = authored_standard::STANDARD.runtime(Default::default());
        let loaded = load_bytecode(&mut runtime, "native-imports", program).unwrap();
        let _loaded_program = loaded;
        let loaded = runtime.select_program(&_loaded_program).unwrap();
        let mut vm = runtime;
        vm.collect_garbage().unwrap();
        let baseline = vm.gc_stats();
        assert_eq!(
            vm.execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
                .unwrap()
                .return_value
                .as_i32(),
            Some(42)
        );
        vm.collect_garbage().unwrap();
        assert_eq!(
            vm.gc_stats().root_registrations,
            baseline.root_registrations
        );
    }
}

#[rstest]
#[case::binding(0)]
#[case::parameter_arity(1)]
#[case::result_type(2)]
#[case::requirements(3)]
#[case::instance_arguments(4)]
#[case::declaration(5)]
#[case::native_slot(6)]
fn forged_native_imports_reject_bindings_signatures_and_obligations(#[case] corrupt: usize) {
    let module = cell_module();
    let program = fixture(
        include_str!("../../../../tests/fixtures/native/native-artifact-import-obligations.kgr"),
        Some((&module, CELL_PROVIDER)),
    );
    let context = DefinitionContext::new().unwrap();
    let (definitions, program) = program
        .import_into(&context, &Default::default())
        .unwrap()
        .into_parts();
    let (member, slot) = program
        .modules
        .iter()
        .enumerate()
        .find_map(|(member, module)| {
            module
                .native_imports
                .iter()
                .position(|import| {
                    definitions
                        .resolve(import.binding)
                        .unwrap()
                        .last()
                        .is_some_and(|part| part.name == "contains")
                })
                .map(|slot| (member, slot))
        })
        .unwrap();
    assert!(
        !program.modules[member].native_imports[slot]
            .requirements
            .is_empty()
    );
    assert!(
        !program.modules[member].native_imports[slot]
            .instance
            .arguments
            .is_empty()
    );

    assert_answer(
        &mut cell_runtime(&module),
        DefinitionMetadata::checked(definitions.clone(), program.clone(), &Default::default())
            .unwrap(),
    );
    let mut forged = program;
    let import = &mut forged.modules[member].native_imports[slot];
    match corrupt {
        0 => import.binding = renamed(&context, import.binding, "uninstalled"),
        1 => {
            import.signature.params.pop().unwrap();
        }
        2 => import.signature.result = Ty::Builtin(BuiltinType::I32),
        3 => import.requirements.clear(),
        4 => import.instance.arguments.clear(),
        5 => {
            import.instance.declaration =
                renamed(&context, import.instance.declaration, "unpublished")
        }
        6 => {
            let instruction = forged.modules[member]
                .functions
                .iter_mut()
                .flat_map(|function| &mut function.instructions)
                .find(|instruction| {
                    matches!(instruction, BytecodeInstruction::Call {
                        callee: CallTarget::Native(id), ..
                    } if id.index() == slot)
                })
                .unwrap();
            let BytecodeInstruction::Call { callee, .. } = instruction else {
                unreachable!()
            };
            *callee = CallTarget::Native(NativeImportId::new(usize::MAX));
        }
        _ => unreachable!(),
    }
    assert!(
        verify_program(&forged, &context.snapshot(), &Default::default()).is_err(),
        "accepted corruption {corrupt}"
    );
    assert!(
        KbcArtifact::from_program(
            forged.clone(),
            Default::default(),
            &context,
            &Default::default()
        )
        .is_err(),
        "artifact accepted corruption {corrupt}"
    );
    let mut runtime = cell_runtime(&module);
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    assert!(
        load_bytecode(
            &mut runtime,
            "forged-native",
            DefinitionMetadata::checked(context.snapshot(), forged, &Default::default()).unwrap()
        )
        .is_err(),
        "runtime accepted corruption {corrupt}"
    );
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

#[test]
fn concrete_native_storage_signatures_preserve_element_types() {
    let module = cell_module();
    let program = fixture(
        include_str!("../../../../tests/fixtures/native/native-artifact-concrete-signatures.kgr"),
        Some((&module, CELL_PROVIDER)),
    );
    let context = DefinitionContext::new().unwrap();
    let (definitions, program) = program
        .import_into(&context, &Default::default())
        .unwrap()
        .into_parts();
    assert!(
        program
            .modules
            .iter()
            .flat_map(|module| &module.native_imports)
            .any(|import| matches!(
                import.signature.params.as_slice(),
                [Ty::NativeObject(nominal), Ty::Builtin(BuiltinType::I32)]
                    if nominal.arguments == [Ty::Builtin(BuiltinType::I32)]
            ))
    );
    let decoded = round_trip_program(
        DefinitionMetadata::checked(definitions.clone(), program.clone(), &Default::default())
            .unwrap(),
    );
    for program in [
        DefinitionMetadata::checked(definitions.clone(), program, &Default::default()).unwrap(),
        decoded,
    ] {
        let mut runtime = cell_runtime(&module);
        let loaded = load_bytecode(&mut runtime, "native-storage", program).unwrap();
        let _loaded_program = loaded;
        let loaded = runtime.select_program(&_loaded_program).unwrap();
        let mut vm = runtime;
        vm.collect_garbage().unwrap();
        let baseline = vm.gc_stats();
        assert_eq!(
            vm.execute_module(&loaded, ProgramEntry::Main, vm.execution_options())
                .unwrap()
                .return_value
                .as_i32(),
            Some(42)
        );
        vm.collect_garbage().unwrap();
        assert_eq!(
            vm.gc_stats().root_registrations,
            baseline.root_registrations
        );
    }
}

#[test]
fn native_storage_writes_reject_element_type_forgery() {
    let module = cell_module();
    let program = fixture(
        include_str!("../../../../tests/fixtures/native/native-artifact-nested-storage.kgr"),
        Some((&module, CELL_PROVIDER)),
    );
    let context = DefinitionContext::new().unwrap();
    let (definitions, mut program) = program
        .import_into(&context, &Default::default())
        .unwrap()
        .into_parts();
    assert_answer(
        &mut cell_runtime(&module),
        DefinitionMetadata::checked(definitions.clone(), program.clone(), &Default::default())
            .unwrap(),
    );
    let dependency = program
        .modules
        .iter_mut()
        .find(|module| module.identity.path == ["dependency"])
        .unwrap();
    let answer = dependency
        .functions
        .iter_mut()
        .find(|function| function.name == "answer")
        .unwrap();
    let function = answer.id;
    let set_calls = answer.instructions.iter_mut().filter_map(|instruction| {
        let BytecodeInstruction::Call {
            callee: CallTarget::Native(id),
            args,
            ..
        } = instruction
        else {
            return None;
        };
        let import = &dependency.native_imports[id.index()];
        let method = definitions.resolve(import.binding).unwrap().last().unwrap();
        (method.name == "set").then_some((&import.signature.params, args))
    });
    let mut wrong = None;
    let mut destination = None;
    for (params, args) in set_calls {
        match params.as_slice() {
            [Ty::NativeObject(cell), Ty::Builtin(BuiltinType::String)]
                if cell.arguments == [Ty::Builtin(BuiltinType::String)] =>
            {
                wrong = Some(args[0])
            }
            [Ty::NativeObject(outer), item @ Ty::NativeObject(inner)]
                if outer.arguments == [item.clone()]
                    && inner.arguments == [Ty::Builtin(BuiltinType::I32)] =>
            {
                destination = Some(&mut args[1]);
            }
            _ => unreachable!("unexpected storage write signature {params:?}"),
        }
    }
    // Both values are heap handles to the same Native declaration; only the type
    // argument distinguishes the initialized Cell<String> from Cell<i32>.
    *destination.unwrap() = wrong.unwrap();
    assert_eq!(
        verify_program(&program, &definitions, &Default::default()),
        Err(BytecodeVerificationError::InvalidOperation {
            function,
            reason: "invalid collection access flow",
        })
    );
    assert!(
        KbcArtifact::from_program(
            program.clone(),
            Default::default(),
            &context,
            &Default::default()
        )
        .is_err()
    );
    let mut runtime = cell_runtime(&module);
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    assert!(
        load_bytecode(
            &mut runtime,
            "forged-storage",
            DefinitionMetadata::checked(definitions, program, &Default::default()).unwrap()
        )
        .is_err()
    );
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

fn renamed(context: &DefinitionContext, id: DefinitionId, name: &str) -> DefinitionId {
    let definitions = context.snapshot();
    let parent = definitions.parent(id).unwrap().unwrap();
    let segment = definitions.resolve(id).unwrap().last().unwrap();
    context
        .intern_child(parent, segment.kind, name, segment.occurrence)
        .unwrap()
}
