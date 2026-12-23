use super::{AdmissionError, CheckedCompilation};
use crate::{
    source::{
        program::lower_program,
        provenance::update::{FactKind, SourceBodyKind, TokenRange},
    },
    tests::{
        common::{compilation, program_ok},
        provider::{document, with_dependency},
        standard,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_core_image as core_image;
use kagari_core_source::include_foundation;
use kagari_exec::declarations::{
    FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{
        HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
    native::{NativeStorageLayout, is_buffer_declaration, is_foundation_provider},
    verify::validate_native_declarations,
};
use kagari_exec::exec_types::{
    PublicItem,
    named::{NamedContract, verify as named_verify},
};
use kagari_exec::layout::LayoutValidationError;
use kagari_hir::hir::item::function::FunctionImplementation;
use kagari_mir::{
    instruction::{CallTarget, ConstructionTarget, Instruction},
    program::{ProgramErrorKind, verify_program},
};
use kagari_sema::{db::SemanticDb, resolver::resolved::ResolvedName};
use kagari_source::{
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{GenericParam, Ty, TyKind},
    visibility::Visibility,
};
use std::{slice, sync::Arc};

const HOST_MARKER: &str = include_str!("../../../tests/fixtures/admission/host-marker.kgr");

#[test]
fn reserved_native_admission_uses_the_private_abi_not_packaged_source_bytes() {
    let cancel = CancellationToken::default();
    let input = include_foundation(Default::default(), &cancel).unwrap();
    let ops = input.module(&Protocol::Add.module()).unwrap();
    let without_ops = input
        .project_modules(
            |file| (file.id() != ops.id()).then(|| file.module_identity().clone()),
            input.packages().clone(),
            &cancel,
        )
        .unwrap();
    let mut database = SemanticDb::default();
    for (visibility, expected) in [
        ("", None),
        (
            "pub(crate) ",
            Some(AdmissionError::InvalidModule(
                "reserved Native declaration and runtime ABI disagree",
            )),
        ),
    ] {
        assert!(ops.text().contains("native fn range_bound"));
        let edited = ops.text().replace(
            "native fn range_bound",
            &format!("{visibility}native fn range_bound"),
        );
        let replacement = Arc::new(
            SourceFile::new_in_module(
                ops.name(),
                format!("// Independently captured source.\n{edited}"),
                ops.module_identity().clone(),
            )
            .unwrap(),
        );
        let source = without_ops
            .clone()
            .include_files([replacement.clone()], &cancel)
            .unwrap();
        let snapshot = database.snapshot(source, &cancel).unwrap();
        let checked = snapshot.check_program(replacement.id(), &cancel).unwrap();
        assert_eq!(
            CheckedCompilation::from_program(&checked, &cancel).err(),
            expected,
            "reserved Native visibility {visibility:?}"
        );
    }
}

fn host_provider(identity: &ModuleIdentity) -> (ExecutableModule, DefinitionId) {
    let owner = DefinitionId::root(identity.clone()).unwrap();
    let player = owner.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let provider = ExecutableModule {
        identity: identity.clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_fields: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: player.clone(),
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
    };
    (provider, player)
}

#[test]
fn source_host_requires_a_schema_from_its_exact_provider_owner() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let owner = ModuleIdentity::root("game");
    let file = document(&mut sources, "marker.kgr", &owner, HOST_MARKER);
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let (provider, player) = host_provider(&owner);
    assert_eq!(
        CheckedCompilation::from_program(&checked, &cancel).err(),
        Some(AdmissionError::MissingHostSchema(player.clone())),
    );

    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&owner, &provider)],
        &cancel,
    )
    .unwrap();
    let module = admitted.module(admitted.root()).unwrap();
    let [schema] = module.registered_host_schemas() else {
        panic!("exactly one projected Host schema");
    };
    assert_eq!(schema.declaration, player);
    assert_eq!(schema.definition, provider.host_schemas[0].definition);
    assert!(module.registered_host_fields().is_empty());
    let types = &admitted.exports().namespaces()[&owner].types;
    assert_eq!(types.len(), 1);
    assert!(types.contains_key("Player"));

    let outside = owner.child("outside").unwrap();
    for (evidence, reason) in [
        (
            vec![(&outside, &provider)],
            "provider owner outside checked closure",
        ),
        (
            vec![(&owner, &provider), (&owner, &provider)],
            "duplicate provider owner",
        ),
    ] {
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, &cancel)
                .err(),
            Some(AdmissionError::InvalidModule(reason)),
        );
    }
}

#[test]
fn host_evidence_matches_the_checked_schema_and_field_scope() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let owner = ModuleIdentity::root("game");
    let field_source = include_str!("../../../tests/fixtures/admission/host-with-field.kgr");
    let file = document(&mut sources, "marker.kgr", &owner, field_source);
    let foreign_owner = ModuleIdentity::root("detached-provider");
    document(
        &mut sources,
        "detached-provider.kgr",
        &foreign_owner,
        field_source,
    );
    let mut database = SemanticDb::default();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let (marker, player) = host_provider(&owner);
    let (wrong_owner, foreign_player) = host_provider(&foreign_owner);
    let member = |player: &DefinitionId| {
        HostFieldRef::new(player.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap()
    };
    let hp = member(&player);
    let mut provider = marker.clone();
    provider.host_schemas[0].definition.fields.push(FieldDef {
        name: "hp".into(),
        ty: Ty::builtin(BuiltinType::I32),
        mutable: false,
        visibility: Visibility::Public,
        host_policy: Some(HostFieldPolicy { readable: true }),
    });
    provider.host_fields.push(hp.clone());
    let admit = |records: &ExecutableModule| {
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&owner, records)],
            &cancel,
        )
    };
    let admitted = admit(&provider).unwrap();
    let module = admitted.module(&owner).unwrap();
    assert_eq!(module.registered_host_fields(), slice::from_ref(&hp));
    assert_eq!(
        hp.resolve(&module.registered_host_schemas()[0]).unwrap().ty,
        Ty::builtin(BuiltinType::I32)
    );

    let mut generic = provider.clone();
    generic.host_schemas[0]
        .definition
        .generic_params
        .push(GenericParam {
            owner: (&player).into(),
            position: 0,
        });
    let mut writable = provider.clone();
    writable.host_schemas[0].definition.fields[0].mutable = true;
    let mut unreadable = provider.clone();
    unreadable.host_schemas[0].definition.fields[0].host_policy =
        Some(HostFieldPolicy { readable: false });
    let mut duplicate_schema = provider.clone();
    duplicate_schema
        .host_schemas
        .push(provider.host_schemas[0].clone());
    let mut duplicate_field = provider.clone();
    duplicate_field.host_fields.push(hp);
    let mut foreign_field = provider.clone();
    foreign_field.host_fields[0] = member(&foreign_player);
    assert!(checked.dependencies(&foreign_owner).is_none());
    for (record, reason) in [
        (wrong_owner, "provider module identity mismatch"),
        (marker, "Host declaration and provider schema disagree"),
        (generic, "Host declaration and provider schema disagree"),
        (writable, "Host declaration and provider schema disagree"),
        (
            unreadable,
            "invalid executable Host schema or field registration",
        ),
        (duplicate_schema, "duplicate provider Host schema"),
        (
            duplicate_field,
            "invalid executable Host schema or field registration",
        ),
        (
            foreign_field,
            "definition reference or contract missing from checked scope",
        ),
    ] {
        assert_eq!(
            admit(&record).err(),
            Some(AdmissionError::InvalidModule(reason))
        );
    }

    sources
        .set(
            "marker.kgr",
            include_str!("../../../tests/fixtures/admission/same-named-struct.kgr").into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    assert_eq!(
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&owner, &provider)],
            &cancel
        )
        .err(),
        Some(AdmissionError::InvalidModule(
            "definition reference or contract missing from checked scope"
        )),
    );
}

#[test]
fn foreign_native_slots_keep_closed_applied_receivers_and_trait_arguments() {
    let cancel = CancellationToken::default();
    let supplier = ModuleIdentity::new("pkg", ["provider"]).unwrap();
    let root = ModuleIdentity::new("pkg", ["root"]).unwrap();
    let root_source =
        include_str!("../../../tests/fixtures/admission/conditional-native-valid.kgr");
    let mut sources = SourceDatabase::default();
    let provider_file = document(
        &mut sources,
        "provider.kgr",
        &supplier,
        include_str!("../../../tests/fixtures/admission/conditional-native-provider.kgr"),
    );
    let root_file = document(&mut sources, "root.kgr", &root, root_source);
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    let checked = snapshot.check_program(root_file, &cancel).unwrap();
    let provider = checked
        .modules()
        .iter()
        .find(|module| module.lowered.source.id() == provider_file)
        .unwrap();
    let native_declarations = provider
        .lowered
        .module
        .headers
        .functions
        .iter()
        .filter(|function| {
            matches!(function.name.as_str(), "read" | "echo")
                && function.implementation == FunctionImplementation::Native
        })
        .map(|function| {
            let id = provider
                .declarations
                .definition(ResolvedName::Function(function.id))
                .unwrap();
            NativeDeclaration {
                declaration: id.clone(),
                function: FnDecl {
                    signature: provider
                        .authored_native(id, &cancel)
                        .unwrap()
                        .declared_signature(&cancel)
                        .unwrap()
                        .signature,
                    implementation: CallableImplementation::Native(id.clone()),
                    host_policy: None,
                    method_policy: Default::default(),
                },
                concrete_result: None,
                callable_requirements: vec![],
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(native_declarations.len(), 2);
    let evidence = ExecutableModule {
        identity: supplier.clone(),
        native_declarations,
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let input = CheckedCompilation::from_exact_provider_evidence(
        &checked,
        [(&supplier, &evidence)],
        &cancel,
    )
    .unwrap();
    for native in &evidence.native_declarations {
        assert_eq!(
            input
                .module(&supplier)
                .unwrap()
                .admitted_native_declaration(&native.declaration),
            Some(native)
        );
        assert!(
            input
                .module(&root)
                .unwrap()
                .admitted_native_declaration(&native.declaration)
                .is_none()
        );
    }
    let mir = lower_program(&input, &Default::default()).unwrap();
    let supplier_code = mir
        .modules()
        .iter()
        .find(|module| module.identity == supplier)
        .unwrap();
    let caller = mir
        .modules()
        .iter()
        .find(|module| module.identity == root)
        .unwrap();
    let main = caller
        .functions
        .iter()
        .find(|body| body.instance.declaration.name() == Some("main"))
        .unwrap();
    let instructions = || main.blocks.iter().flat_map(|block| &block.instructions);
    let (implementation, arguments) = instructions()
        .find_map(|op| match op {
            Instruction::MakeInterface {
                target:
                    ConstructionTarget::Declared {
                        implementation,
                        arguments,
                        ..
                    },
                ..
            } => Some((implementation, arguments)),
            _ => None,
        })
        .unwrap();
    let owner = implementation.authored().unwrap();
    assert_eq!(owner.module(), &supplier);
    let integer = Ty::builtin(BuiltinType::I32);
    let boolean = Ty::builtin(BuiltinType::Bool);
    assert!(arguments.is_empty());
    let read = owner.child(DefinitionKind::Method, "read", 0).unwrap();
    let target = supplier_code
        .native_targets
        .iter()
        .find(|target| target.instance.declaration == read)
        .unwrap();
    assert!(target.instance.arguments.is_empty());
    assert!(
        matches!(target.signature.params[0].kind(), TyKind::Struct(receiver) if receiver.arguments == [integer.clone()])
    );
    assert_eq!(target.signature.result, integer);
    let [bound] = target.requirements.as_slice() else {
        panic!("Read's selected Native body requires one closed bound");
    };
    assert_eq!(bound.ty, integer);
    let [constraint] = bound.constraints.as_slice() else {
        panic!("Read's selected Native body requires Enabled");
    };
    assert_eq!(constraint.declaration.module(), &supplier);
    assert_eq!(constraint.declaration.name(), Some("Enabled"));
    let tables = supplier_code
        .abi
        .public_items
        .iter()
        .filter_map(|item| match item {
            PublicItem::InterfaceTable(table) if !table.methods.is_empty() => Some(table),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(tables.len(), 2);
    let slot = |id: &DefinitionId| {
        let table = tables
            .iter()
            .find(|table| table.key.authored() == id.parent())
            .unwrap();
        let [method] = table.methods.as_slice() else {
            panic!("one Native slot")
        };
        assert_eq!(method.signature.name, id.name().unwrap());
        assert_eq!(
            method.implementation,
            CallableImplementation::Native(id.clone())
        );
        assert!(method.signature.generic_params.is_empty());
        assert!(supplier_code.interface_instances.iter().any(|application| application.key == table.key && application.arguments.is_empty()));
        let TyKind::Trait(interface) = table.trait_type.kind() else {
            panic!("trait table")
        };
        interface
    };
    let interface = slot(&target.instance.declaration);
    assert_eq!(interface.declaration.name(), Some("Read"));
    assert_eq!(interface.arguments, slice::from_ref(&integer));
    let calls = instructions()
        .filter_map(|op| match op {
            Instruction::Call {
                callee: CallTarget::Native(import),
                ..
            } => Some(import),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [target] = calls.as_slice() else {
        panic!("the static Echo call has one direct Native import");
    };
    assert_eq!(target.instance.declaration.name(), Some("echo"));
    assert_eq!(
        slot(&target.instance.declaration).declaration.name(),
        Some("Echo")
    );
    assert!(target.instance.arguments.is_empty());
    assert_eq!(target.signature.result, boolean);

    // A consumer's copy cannot discharge the provider's construction obligation.
    let application = supplier_code
        .interface_instances
        .iter()
        .find(|instance| &instance.key == implementation)
        .unwrap()
        .clone();
    let mut forged = mir.into_unverified(&cancel).unwrap();
    for module in &mut forged.modules {
        if module.identity == supplier {
            module
                .interface_instances
                .retain(|instance| instance != &application);
        } else if module.identity == root && !module.interface_instances.contains(&application) {
            module.interface_instances.push(application.clone());
        }
    }
    let error = verify_program(forged, &cancel).unwrap_err();
    assert_eq!(*error.module, root);
    assert!(matches!(error.kind, ProgramErrorKind::InvalidGraph));
}

#[test]
fn buffer_contract_survives_source_admission_and_portable_verification() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap();
    let source = include_foundation(Default::default(), &cancel).unwrap();
    let file = source.module(&owner).unwrap().id();
    let snapshot = SemanticDb::default().snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir = lower_program(&input, &Default::default()).unwrap();
    let abi = &mir
        .modules()
        .iter()
        .find(|module| module.identity == owner)
        .unwrap()
        .abi;
    let mut evidence = core_image::evidence()
        .unwrap()
        .iter()
        .filter(|record| checked.dependencies(&record.identity).is_some())
        .cloned()
        .collect::<Vec<_>>();
    let module = evidence
        .iter_mut()
        .find(|record| record.identity == owner)
        .unwrap();
    let [storage] = module.native_storage.as_slice() else {
        panic!("only Buffer has Native storage");
    };
    assert!(is_buffer_declaration(&storage.declaration));
    assert_eq!(
        storage.definition.kind,
        TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
    );
    let mut foundation = 0;
    let mut guard_methods = Vec::new();
    for native in &abi.native_declarations {
        let id = &native.declaration;
        if is_foundation_provider(id) {
            assert_eq!(id.parent().unwrap().occurrence(), Some(0));
            foundation += 1;
        } else {
            assert!(native.function.signature.generic_params.is_empty());
            if id.kind() == Some(DefinitionKind::Method) {
                assert!(
                    matches!(native.function.signature.params[0].ty.kind(), TyKind::Struct(guard) if guard.declaration.name() == Some("Guard"))
                );
                guard_methods.push(id.name().unwrap());
            }
        }
    }
    assert_eq!(foundation, 10);
    guard_methods.sort_unstable();
    assert_eq!(guard_methods, ["exclusive", "leave", "probe"]);
    let mut named = abi.named_declarations.clone();
    named_verify::validate(&named, &[], &owner, &cancel).unwrap();
    let mut oversized = named.iter().find(|record| {
        matches!(&record.contract, NamedContract::Function(f) if !f.signature.params.is_empty())
    }).unwrap().clone();
    let NamedContract::Function(function) = &mut oversized.contract else {
        unreachable!()
    };
    let params = &mut function.signature.params;
    params.resize(4097, params[0].clone());
    assert!(matches!(
        named_verify::validate(&[oversized], &[], &owner, &cancel),
        Err(LayoutValidationError::Limit {
            resource: "function parameters",
            limit: 4096
        })
    ));

    // A concealed binder must be detected even without a public table.
    let guard = named
        .iter_mut()
        .find(|record| {
            record.declaration.kind() == Some(DefinitionKind::Impl)
                && record.declaration.occurrence() == Some(1)
        })
        .unwrap();
    let NamedContract::Implementation(header) = &mut guard.contract else {
        panic!("Guard impl");
    };
    header.generic_params.push(GenericParam {
        owner: (&guard.declaration).into(),
        position: 0,
    });
    assert!(named_verify::validate(&named, &[], &owner, &cancel).is_err());

    let constructor = &mut module
        .native_declarations
        .iter_mut()
        .find(|entry| entry.declaration.name() == Some("new"))
        .unwrap()
        .function
        .signature;
    let TyKind::NativeObject(mut applied) = constructor.return_type.clone().into_kind() else {
        panic!("Buffer::new must return Buffer<T>");
    };
    applied.arguments = vec![Ty::builtin(BuiltinType::I32)];
    constructor.return_type = Ty::native_object(applied);
    constructor.generic_params.clear();
    assert_eq!(
        CheckedCompilation::from_core_image_source(&checked, &evidence, &cancel).err(),
        Some(AdmissionError::InvalidModule(
            "Native declaration and provider signature disagree"
        ))
    );
}

#[test]
fn source_native_revalidates_the_normalized_result_type() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::root("provider");
    let id = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Function, "read", 0)
        .unwrap();
    for (source, result_is_host) in [
        (
            include_str!("../../../tests/fixtures/admission/native-result-projection.kgr"),
            false,
        ),
        (
            include_str!("../../../tests/fixtures/admission/native-host-result-projection.kgr"),
            true,
        ),
    ] {
        let mut sources = SourceDatabase::default();
        let file = document(&mut sources, "projection.kgr", &owner, source);
        let snapshot = SemanticDb::default()
            .snapshot(sources.snapshot(), &cancel)
            .unwrap();
        let checked = snapshot.check_program(file, &cancel).unwrap();
        let authored = checked.root().authored_native(&id, &cancel).unwrap();
        let signature = authored.declared_signature(&cancel).unwrap().signature;
        assert!(matches!(
            (signature.return_type).kind(),
            TyKind::Projection { .. }
        ));
        let (mut provider, player) = host_provider(&owner);
        provider.native_declarations.push(NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature,
                implementation: CallableImplementation::Native(id.clone()),
                host_policy: None,
                method_policy: Default::default(),
            },
            concrete_result: None,
            callable_requirements: vec![],
        });
        assert!(
            validate_native_declarations(&provider.native_declarations, &owner, &cancel).is_err()
        );
        let result = CheckedCompilation::from_exact_provider_evidence(
            &checked,
            [(&owner, &provider)],
            &cancel,
        );
        if !result_is_host {
            let admitted = result.unwrap();
            let native = admitted
                .module(&owner)
                .unwrap()
                .admitted_native_declaration(&id)
                .unwrap();
            assert_eq!(
                native.function.signature.return_type,
                Ty::builtin(BuiltinType::I32)
            );
        } else {
            assert_eq!(
                authored
                    .normalized_signature(&cancel)
                    .unwrap()
                    .signature
                    .return_type,
                Ty::host(player),
            );
            assert_eq!(
                result.err(),
                Some(AdmissionError::InvalidModule(
                    "invalid executable Native declaration"
                )),
            );
        }
    }
}

#[test]
fn admission_attaches_static_initializer_provenance_without_retaining_other_body_facts() {
    let program = program_ok(include_str!(
        "../../../tests/fixtures/updates/initializer-evidence.kgr"
    ));
    let admitted = compilation(&program);
    let module = admitted.module(admitted.root()).unwrap();
    let [item] = module.headers().statics.as_slice() else {
        panic!("one checked static");
    };
    let span = module.static_initializer_span(item.id).unwrap();
    assert_eq!(
        &module.source().text()[span.start..span.end],
        "{\n    val sum: Number = helper() + C;\n    sum\n}"
    );

    let evidence = module.provenance();
    let [initializer] = evidence.initializers.as_slice() else {
        panic!("one admitted initializer");
    };
    assert_eq!(initializer.declaration.module(), admitted.root());
    assert_eq!(initializer.declaration.name(), Some("N"));
    let body = evidence
        .bodies
        .iter()
        .find(|body| body.declaration == initializer.declaration)
        .unwrap();
    assert_eq!(body.kind, SourceBodyKind::StaticInitializer);
    assert_eq!(body.initializer, Some(TokenRange { start: 0, end: 14 }));
    assert_eq!(
        body.tokens
            .iter()
            .map(|token| token.text.as_str())
            .collect::<Vec<_>>(),
        [
            "{", "val", "sum", ":", "Number", "=", "helper", "(", ")", "+", "C", ";", "sum", "}"
        ],
    );
    assert!(body.facts.iter().any(|fact| {
        fact.kind == FactKind::Reference
            && fact
                .targets
                .iter()
                .any(|target| target.module() == admitted.root() && target.name() == Some("C"))
    }));
    for (name, kind) in [
        ("C", SourceBodyKind::Constant),
        ("helper", SourceBodyKind::Function),
    ] {
        assert!(
            evidence
                .bodies
                .iter()
                .any(|body| { body.declaration.name() == Some(name) && body.kind == kind })
        );
    }
    assert!(
        evidence
            .bodies
            .iter()
            .filter(|body| body.kind != SourceBodyKind::StaticInitializer)
            .all(|body| {
                body.initializer.is_none() && body.tokens.is_empty() && body.facts.is_empty()
            })
    );

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        CheckedCompilation::from_program(&program, &cancelled).err(),
        Some(AdmissionError::Cancelled),
    );
}

#[test]
fn standard_source_does_not_supply_authored_native_evidence() {
    let program = program_ok(include_str!(
        "../../../tests/fixtures/admission/standard-math.kgr"
    ));
    let math = ModuleIdentity::new("kagari-std", ["math"]).unwrap();
    assert!(program.dependencies(&math).is_some());
    let providers = standard::evidence()
        .iter()
        .map(|record| (&record.identity, record))
        .filter(|(owner, _)| *owner != &math && program.dependencies(owner).is_some())
        .collect::<Vec<_>>();
    let Err(AdmissionError::MissingNativeEvidence(entry)) =
        CheckedCompilation::from_program_with_provider_evidence(
            &program,
            &providers,
            &CancellationToken::default(),
        )
    else {
        panic!("checked standard source does not supply executable Native evidence");
    };
    assert_eq!(entry.module(), &math);
    let admitted = compilation(&program);
    assert!(
        admitted
            .module(entry.module())
            .unwrap()
            .admitted_native_declaration(&entry)
            .is_some()
    );
}

#[test]
fn imported_native_interface_fields_without_executable_adapters_are_rejected() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let provider = ModuleIdentity::root("counter-api");
    let importer = ModuleIdentity::root("app");
    document(
        &mut sources,
        "api.kgr",
        &provider,
        include_str!("../../../tests/fixtures/admission/native-field-provider.kgr"),
    );
    let root = document(
        &mut sources,
        "app.kgr",
        &importer,
        include_str!("../../../tests/fixtures/admission/native-field-user.kgr"),
    );
    let source = with_dependency(sources.snapshot(), &importer, "api", &provider);
    let snapshot = SemanticDb::default().snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    assert!(checked.dependencies(&importer).unwrap().contains(&provider));
    assert_eq!(
        CheckedCompilation::from_program(&checked, &cancel).err(),
        Some(AdmissionError::InvalidModule(
            "Native interface fields have no executable adapters",
        )),
    );

    // The owner has real opaque storage, but the public method with the
    // expected name and signature is script code with no Native binding.
    sources
        .set(
            "api.kgr",
            include_str!("../../../tests/fixtures/admission/native-field-script.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let source = with_dependency(sources.snapshot(), &importer, "api", &provider);
    let snapshot = SemanticDb::default().snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let counter = DefinitionId::root(provider.clone())
        .unwrap()
        .child(DefinitionKind::NativeType, "Counter", 0)
        .unwrap();
    let evidence = ExecutableModule {
        identity: provider.clone(),
        native_declarations: vec![],
        native_storage: vec![TypeDeclaration {
            declaration: counter,
            definition: TypeDef {
                name: "Counter".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    };
    assert_eq!(
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&provider, &evidence)],
            &cancel,
        )
        .err(),
        Some(AdmissionError::InvalidModule(
            "invalid Native snapshot field adapter",
        )),
    );
}
