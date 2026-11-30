use super::{NativeInstallation, NativeStorageRegistrations, SourceRegistrations};
use crate::{
    error::RuntimeErrorKind,
    interpreter_tests::common::round_trip_bytecode,
    native::{
        catalog::{DeclarationCatalog, source::CheckedSourceModule},
        payload::managed::ManagedStorage,
        storage::NativeStorage,
        value_handle::ScriptValue,
    },
    task::payload::TaskPayload,
    test_support::{bytecode::load_bytecode, native::program::ProgramFixture},
    value::{arrays::ArrayObject, native::NativeObject},
};
use kagari_bytecode::{module::BytecodeModule, program::ModuleRef};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, metadata::DefinitionMetadata},
};
use kagari_compiler::{bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir};
use kagari_contract::types::PublicItem;
use kagari_hir::{
    analysis::AnalysisDatabase,
    compile_input::{
        program::{AdmissionError, CheckedCompilation},
        provider::project_provider_modules,
    },
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::declaration::{TypeDefKind, native::NativeStorageLayout};
use std::task::{Context, Poll, Waker};

const SOURCE: &str =
    include_str!("../../../../tests/fixtures/native/checked-source-task-storage.kgr");

#[test]
fn checked_source_storage_seals_layouts_and_traces_task_results_after_loading() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity {
        package: PackageId("kagari-core".into()),
        path: vec!["task".into()],
    };
    let packages =
        PackageEnvironment::new([(owner.package.clone(), PackageScope::default())].into()).unwrap();
    let mut sources = SourceDatabase::default();
    let input = sources
        .replace_captured(
            vec![CapturedSource {
                key: "task.kgr".into(),
                display_name: "task.kgr".into(),
                module: owner.clone(),
                text: SOURCE.into(),
            }],
            packages,
            &cancel,
        )
        .unwrap();
    let file = input.module(&owner).unwrap().id();
    let mut analysis = AnalysisDatabase::default();
    let signatures = analysis.signatures(input.clone(), &cancel).unwrap();
    let [provider]: [_; 1] = project_provider_modules(&signatures, [file], &cancel)
        .unwrap_or_else(|error| {
            let diagnostics: Vec<_> = signatures
                .declaration_snapshot()
                .files()
                .filter_map(|file| signatures.file(file.source().id()))
                .flat_map(|file| file.diagnostics())
                .collect();
            panic!("{error:?}: {diagnostics:?}");
        })
        .try_into()
        .unwrap();
    let catalog = DeclarationCatalog::from_checked_source(
        [CheckedSourceModule {
            identity: provider.identity,
            definitions: provider.definitions,
            types: provider.types,
            traits: provider.traits,
            implementations: provider.implementations,
            native_signatures: provider.native_signatures,
        }],
        &cancel,
    )
    .unwrap();
    let task = catalog.named_type(&owner, "Task").unwrap();
    let scope = catalog.named_type(&owner, "TaskScope").unwrap();
    let local = catalog.named_type(&owner, "Local").unwrap();
    let types = || {
        vec![
            (task.clone(), NativeStorage::task()),
            (scope.clone(), NativeStorage::task_scope()),
            (local.clone(), NativeStorage::data::<i32>()),
        ]
    };
    let prepare = |types| {
        NativeInstallation::prepare_checked_source(
            &[],
            catalog.clone(),
            [],
            SourceRegistrations {
                storage: NativeStorageRegistrations { types },
                ..Default::default()
            },
            &cancel,
        )
    };
    let mut swapped = types();
    swapped[0].1 = NativeStorage::task_scope();
    let mut duplicate = types();
    duplicate.push((task.clone(), NativeStorage::task()));
    let mut managed = ManagedStorage::<i32>::new();
    let arity = local.declaration.generic_params.len();
    managed
        .type_parameter_field::<ScriptValue>("value", arity)
        .unwrap();
    let mut invalid_field = types();
    invalid_field[2].1 = managed.finish();
    for (registrations, reason) in [
        (vec![], "missing storage"),
        (swapped, "differs from its checked source declaration"),
        (duplicate, "duplicate checked Native storage target"),
        (invalid_field, "managed field type parameter is outside"),
    ] {
        let error = prepare(registrations).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains(reason), "{error}");
    }
    let installation = prepare(types()).unwrap();
    let [evidence] = installation.executable_modules().as_ref() else {
        panic!("a storage-only provider must publish executable evidence");
    };
    assert_eq!(evidence.records().identity, owner);
    assert_eq!(evidence.records().native_storage.len(), 3);

    let snapshot = analysis.snapshot(input, &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let definitions = checked.root().definitions();
    let handle = definitions.lookup_module(&owner).unwrap();
    let task_path = task.definitions().resolve(task.id()).unwrap().to_path();
    assert!(matches!(
        CheckedCompilation::from_program(&checked, &cancel),
        Err(AdmissionError::MissingNativeStorage(path)) if path == task_path
    ));
    let local_path = local.definitions().resolve(local.id()).unwrap().to_path();
    let task_id = evidence.definitions().lookup(&task_path).unwrap();
    let local_id = evidence.definitions().lookup(&local_path).unwrap();
    assert_ne!(definitions.lookup(&task_path).unwrap(), task_id);
    let mut missing = evidence.records().clone();
    missing
        .native_storage
        .retain(|record| record.declaration != local_id);
    let mut stale_layout = evidence.records().clone();
    stale_layout
        .native_storage
        .iter_mut()
        .find(|record| record.declaration == task_id)
        .unwrap()
        .definition
        .kind = TypeDefKind::NativeStorage(NativeStorageLayout::Opaque);
    let mut stale_bounds = evidence.records().clone();
    stale_bounds
        .native_storage
        .iter_mut()
        .find(|record| record.declaration == local_id)
        .unwrap()
        .definition
        .bounds
        .clear();
    let mut duplicate = evidence.records().clone();
    duplicate
        .native_storage
        .push(duplicate.native_storage[0].clone());
    let disagree =
        AdmissionError::InvalidModule("Native storage declaration and provider contract disagree");
    for (records, expected) in [
        (missing, AdmissionError::MissingNativeStorage(local_path)),
        (stale_layout, disagree.clone()),
        (stale_bounds, disagree),
        (
            duplicate,
            AdmissionError::InvalidModule("duplicate provider Native storage record"),
        ),
    ] {
        let records =
            DefinitionMetadata::checked(evidence.definitions().clone(), records, &cancel).unwrap();
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(
                &checked,
                &[(handle, &records)],
                &cancel
            )
            .err(),
            Some(expected),
        );
    }
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(handle, evidence)],
        &cancel,
    )
    .unwrap();
    let mir = lower_program_to_mir(&admitted, &Default::default()).unwrap();
    let bytecode = round_trip_bytecode(
        lower_program_to_bytecode(&mir, &Default::default())
            .unwrap()
            .into_unverified(),
    );
    let mut runtime = installation.runtime(Default::default());
    let member = bytecode
        .records()
        .modules
        .iter()
        .find(|m| m.identity == owner)
        .unwrap();
    let public_type = |name| {
        member
            .public_items
            .iter()
            .find_map(|item| match item {
                PublicItem::Type(ty) if ty.name == name => Some(ty.clone()),
                _ => None,
            })
            .unwrap()
    };
    let mut task_type = public_type("Task");
    task_type.kind = TypeDefKind::NativeStorage(NativeStorageLayout::Opaque);
    let different = ProgramFixture {
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity: owner,
            public_items: vec![
                PublicItem::Type(task_type),
                PublicItem::Type(public_type("TaskScope")),
            ],
            private_types: member.private_types.clone(),
            trait_contracts: member.trait_contracts.clone(),
            ..Default::default()
        }],
        exports: Default::default(),
    }
    .metadata(bytecode.definitions().clone(), &cancel)
    .unwrap();
    let error = load_bytecode(&mut runtime, "different-layout", different).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error.to_string().contains("checked source Native storage"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);

    let loaded = load_bytecode(&mut runtime, "checked-storage", bytecode).unwrap();
    let scope = runtime.create_task_scope(&loaded).unwrap();
    let factory = runtime
        .execute(&loaded, "factory", &[], &Default::default())
        .unwrap()
        .return_value;
    let task = runtime
        .spawn_task(scope.capability(), &factory)
        .unwrap()
        .unwrap();
    drop(factory);
    let (id, ready) = runtime.task_state(&task).unwrap();
    assert!(!ready);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..10 {
        assert!(matches!(runtime.poll(&mut cx), Poll::Pending));
        if runtime.task_state(&task).unwrap().1 {
            break;
        }
    }
    assert_eq!(runtime.task_state(&task).unwrap(), (id, true));
    assert!(runtime.ready_tasks(&scope).unwrap().is_empty());
    assert!(runtime.take_task_event().is_none());
    runtime.collect_garbage().unwrap();
    // The scheduled record and its report are gone. The Task payload must trace the result.
    runtime
        .memory
        .scope(&runtime.resources, |cx, _| {
            let header = cx.downcast::<NativeObject>(task.get(cx)?.object().unwrap())?;
            let payload = cx.downcast::<TaskPayload>(NativeObject::payload(cx, header))?;
            let result = TaskPayload::get_result(cx, payload)?;
            let array = cx.downcast::<ArrayObject>(result.object().unwrap())?;
            assert_eq!(cx.read(array, ArrayObject::len), 2);
            assert_eq!(
                ArrayObject::get(cx, array, 0)?.retain(cx)?.as_i32(),
                Some(41)
            );
            assert_eq!(
                ArrayObject::get(cx, array, 1)?.retain(cx)?.as_i32(),
                Some(42)
            );
            Ok(())
        })
        .unwrap();
}
