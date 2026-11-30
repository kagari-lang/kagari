use crate::{
    bytecode::lower_program_to_bytecode,
    source::{core_library, program::lower_program_to_mir},
    tests::{common, provider, standard::capture},
};
use kagari_bytecode::program::BytecodeProgram;
use kagari_common::identity::{DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext};
use kagari_contract::types::{PublicItem, named::NamedContract};
use kagari_hir::{analysis::AnalysisDatabase, compile_input::native::checked_native_signature};
use kagari_runtime::{
    host::HostError,
    native::{
        assembly::authoring::PendingBinding,
        binding::NativeBinding,
        declarations::SelectedCall,
        host,
        installation::{NativeInstallation, source::HostRegistrations},
        typed::NativeContext,
    },
    value::view::ValueView,
};
use kagari_source::source_database::SourceDatabase;
use kagari_types::{
    declaration::{
        NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostCallPolicy, HostPassingStyle, HostReflectionPolicy, HostTypeOwnership,
            HostTypePolicy, PathAccess,
        },
        requirement::NativeCallableRequirement,
    },
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

const I32: Ty = Ty::Builtin(BuiltinType::I32);

pub(super) fn root_owner() -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId("pkg".into()),
        path: vec!["root".into()],
    }
}

pub(super) fn provider_owner() -> ModuleIdentity {
    let mut owner = root_owner();
    owner.path.push("provider".into());
    owner
}

pub(super) fn readable_program(source: &str, context: &DefinitionContext) -> BytecodeProgram {
    readable_sources(&[("root", source)], false, context)
}

pub(super) fn readable_sources(
    inputs: &[(&str, &str)],
    host_argument: bool,
    context: &DefinitionContext,
) -> BytecodeProgram {
    let source = if host_argument {
        include_str!("../../../../tests/fixtures/readable-host-provider.kgr")
    } else {
        include_str!("../../../../tests/fixtures/readable-counter-provider.kgr")
    };
    readable_sources_with(inputs, source, context)
}

pub(super) fn readable_sources_with(
    inputs: &[(&str, &str)],
    provider_source: &str,
    context: &DefinitionContext,
) -> BytecodeProgram {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let owner = provider_owner();
    let api = provider::document(&mut sources, "counter.kgr", &owner, provider_source);
    let mut files = vec![api];
    let mut root = None;
    for (name, source) in inputs {
        let identity = ModuleIdentity {
            package: owner.package.clone(),
            path: vec![(*name).into()],
        };
        let text = if *name == "root" {
            format!("use pkg::root::provider::Counter;\n{source}")
        } else {
            (*source).to_owned()
        };
        let file = provider::document(&mut sources, &format!("mem://{name}"), &identity, &text);
        files.push(file);
        if *name == "root" {
            root = Some(file);
        }
    }
    let source = capture(sources.snapshot());
    let mut database = AnalysisDatabase::default();
    let signatures = database.signatures(source.clone(), &cancel).unwrap();
    let file = signatures.file(api).unwrap();
    let definitions = file.definitions();
    let module = definitions.lookup_root(&owner).unwrap();
    let child = |parent, kind, name, occurrence| {
        definitions
            .lookup_child(parent, kind, name, occurrence)
            .unwrap()
    };
    let counter = child(module, DefinitionKind::HostType, "Counter", 0);
    let core = core_library::verified().unwrap();
    let catalog = provider::catalog(&signatures, files)
        .with_verified_modules(
            core,
            core.program().modules.iter().map(|module| &module.identity),
        )
        .unwrap();
    let native = |id| NativeDeclaration {
        declaration: id,
        function: checked_native_signature(file, id, &cancel)
            .unwrap()
            .into_records(),
        callable_requirements: vec![],
        concrete_result: None,
        path_operation: None,
    };
    let host_method = |method, occurrence| {
        let implementation = child(module, DefinitionKind::Impl, "", occurrence);
        let mut declaration = native(child(implementation, DefinitionKind::Method, method, 0));
        let returns_host = declaration.function.return_type == Ty::Host(counter);
        let policy = HostCallPolicy {
            passing: vec![if returns_host {
                HostPassingStyle::Owned
            } else {
                HostPassingStyle::SharedBorrow
            }],
            effects: Default::default(),
        };
        declaration.function.host_policy = Some(policy.clone());
        let binding = host::callback(policy, move |_, arguments| {
            let [receiver] = arguments else {
                return Err(HostError::new("expected Counter receiver"));
            };
            Ok(if returns_host {
                *receiver
            } else {
                ValueView::from(7i32)
            })
        });
        (
            provider::scoped(definitions, declaration),
            PendingBinding::implementation_send(binding),
        )
    };
    let mut bindings = vec![host_method("get", 0)];
    if definitions
        .lookup_child(module, DefinitionKind::Impl, "", 1)
        .is_some()
    {
        bindings.push(host_method("mark", 1));
    }
    if let Some(check) =
        definitions.lookup_child(module, DefinitionKind::Function, "check_value", 0)
    {
        let root = definitions.lookup_root(&root_owner()).unwrap();
        let interface = child(root, DefinitionKind::Trait, "CallableOnly", 0);
        let member = child(interface, DefinitionKind::Method, "check", 0);
        let mut check = native(check);
        check.callable_requirements.push(NativeCallableRequirement {
            receiver: I32,
            interface: NominalTy {
                declaration: interface,
                arguments: vec![],
                associated_types: Default::default(),
            },
            member,
            arguments: vec![],
        });
        bindings.push((
            provider::scoped(definitions, check),
            PendingBinding::implementation_with(|prep| {
                let declaration = prep.declaration();
                let operation = SelectedCall::at_slot(declaration, 0)?;
                Ok(NativeBinding::declared(
                    declaration,
                    move |cx: &mut NativeContext<'_>, (value,): (i32,)| {
                        cx.selected_method::<(i32,), i32>(&operation)?
                            .call(cx, (value,))
                    },
                ))
            }),
        ));
    }
    let schema = provider::scoped(
        definitions,
        TypeDeclaration {
            declaration: counter,
            definition: TypeDef {
                name: "Counter".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::Opaque,
                    reflection: HostReflectionPolicy::Hidden,
                    path_access: PathAccess::None,
                }),
                fields: vec![],
                variants: vec![],
                generic_params: vec![],
                bounds: vec![],
            },
        },
    );
    let providers = NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        bindings,
        HostRegistrations {
            types: vec![schema],
            paths: vec![],
        },
        &cancel,
    )
    .unwrap();
    let snapshot = database.snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root.unwrap(), &cancel).unwrap();
    let input = common::compilation_with(&checked, providers.executable_modules());
    let ir = lower_program_to_mir(&input, &Default::default()).unwrap();
    common::adopt_bytecode(
        context,
        lower_program_to_bytecode(&ir, &Default::default())
            .unwrap()
            .into_unverified(),
    )
}

pub(super) fn replace_readable_result(program: &mut BytecodeProgram, result: Ty) {
    let provider = program
        .modules
        .iter_mut()
        .find(|module| module.identity == provider_owner())
        .unwrap();
    let table = provider
        .public_items
        .iter_mut()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table)
                if table.methods.iter().any(|method| method.name == "get") =>
            {
                Some(table)
            }
            _ => None,
        })
        .unwrap();
    let Ty::Trait(trait_type) = &mut table.trait_type else {
        panic!("trait instance")
    };
    trait_type.arguments = vec![result.clone()];
    table.methods[0].return_type = result.clone();
    for record in &mut provider.named_declarations {
        if record.declaration == table.declaration {
            let NamedContract::Implementation(header) = &mut record.contract else {
                panic!("implementation header")
            };
            header.trait_type = Some(table.trait_type.clone());
        }
    }
    for declaration in &mut provider.native_declarations {
        if declaration.function.name == "get" {
            declaration.function.return_type = result.clone();
        }
    }
}
