use super::schema::{NominalSchema, bind_make};
use super::*;
#[cfg(feature = "native")]
use crate::program::native::NativeCompiler;
use crate::{context::JitPolicy, program::Compilation};
use crate::{
    declaration_export::ModuleDecl,
    engine::source_bindings::{NativeBindings, NativeTarget},
    error::EmbeddingError,
    runtime::tests::embedding::providers::{bind_host, check, declaration, try_provider_engine},
};
use kagari_bytecode::{artifact::KbcArtifact, instruction::BinaryOp};
use kagari_runtime::native::installation::source::HostRegistrations;
use kagari_runtime::{
    host::{HostError, HostPathAdapter, HostPathOperation, PreparedHostPathWrite},
    native::host,
};
use kagari_runtime::{module::entry::ProgramEntry, value::carriers::RootedValue};

use kagari_types::ty::Ty;
use kagari_types::{
    declaration::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostReflectionPolicy,
            HostTypePolicy,
        },
        path::{
            HostIndexSegmentDeclaration, HostPathDeclaration, HostPathSegmentDeclaration,
            HostVirtualSegmentDeclaration,
        },
    },
    scalar::BuiltinType,
    visibility::Visibility,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering},
};

#[test]
fn source_field_chains_use_offline_contracts_and_evaluate_the_root_once() {
    let schema = NominalSchema::new(
        include_str!("../../../../../tests/fixtures/embedding/host/nominal-field-provider.kgr"),
        Some(PathAccess::ReadOnly),
    );
    let trace = Arc::new(Mutex::new(Vec::new()));
    let mut bindings = schema.bindings();
    bind_make(&mut bindings, trace.clone(), "root");
    let mut unbound = schema.bindings();
    bind_make(&mut unbound, trace.clone(), "root");
    let unbound_engine = schema.engine(unbound, None).unwrap();
    let definitions = DefinitionContext::new().unwrap();
    let path = schema
        .count_path()
        .import_into(&definitions, &Default::default())
        .unwrap();
    let calls = trace.clone();
    let adapter = HostPathAdapter::new().with_read(move |context, _| {
        calls.lock().unwrap().push("read");
        context.runtime_mut().collect_garbage().unwrap();
        Ok(ValueView::from(42))
    });
    let expected = schema.required_types(&definitions);
    let engine = schema.engine(bindings, Some(adapter)).unwrap();
    let artifact = schema.artifact(
        &engine,
        "field.kgr",
        "use left as api; fn main() -> i32 { api::make().related.count }",
    );
    let artifact = adopt_artifact(&definitions, artifact);
    let required = &artifact.records().program.modules[artifact.records().program.root.index()];
    assert_eq!(required.path_declarations, vec![path.records().clone()]);
    assert_eq!(required.external_types.len(), expected.len());
    for schema in &expected {
        assert!(required.external_types.contains(schema));
    }
    for (encoded, jit) in [(false, false), (true, false), (true, true)] {
        let artifact = if encoded {
            KbcArtifact::from_bytes(&artifact.records().to_bytes(artifact.definitions()).unwrap())
                .unwrap()
        } else {
            artifact.clone()
        };
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        let mut runtime = engine.runtime(context.clone());
        let ty = runtime.types().get_by_name("left::Item").unwrap().id;
        runtime
            .register_host_root(HostObjectId(7), ty, HostSchemaEpoch::new(7))
            .unwrap();
        trace.lock().unwrap().clear();
        assert!(
            unbound_engine
                .runtime(context.clone())
                .load_program(
                    (Compilation::from_artifact(
                        artifact.clone(),
                        &Default::default(),
                        &Default::default()
                    )
                    .unwrap())
                    .program(),
                    Default::default()
                )
                .is_err()
        );
        assert!(trace.lock().unwrap().is_empty());
        let loaded_program =
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let report = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &loaded_program,
                    ProgramEntry::Main,
                    &mut backend,
                    &context.cancellation,
                )
                .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                .unwrap();
            runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        } else {
            runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
        }
        .unwrap();
        assert_eq!(report.return_value.as_i32().unwrap(), 42);
        assert_eq!(*trace.lock().unwrap(), ["root", "read"]);
        drop(report);
        assert!(runtime.execution_root().is_none());
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);
    }
}

fn stats_field(name: &str, ty: Ty, access: PathAccess) -> FieldDef {
    FieldDef {
        name: name.into(),
        ty,
        visibility: Visibility::Public,
        mutable: access == PathAccess::ReadWrite,
        host_policy: Some(HostFieldPolicy {
            readable: true,
            path_access: access,
        }),
    }
}

fn stats_schema(
    decl: &ModuleDecl,
    hp_access: PathAccess,
) -> (HostRegistrations, DefinitionMetadata<HostPathDeclaration>) {
    let context = DefinitionContext::new().unwrap();
    let owner = context.intern_root(decl.identity()).unwrap();
    let [stats, player] = ["Stats", "Player"].map(|name| {
        context
            .intern_child(owner, DefinitionKind::HostType, name, 0)
            .unwrap()
    });
    let [baseline, hp] = [(player, "baseline"), (stats, "hp")].map(|(id, name)| {
        context
            .intern_child(id, DefinitionKind::Field, name, 0)
            .unwrap()
    });
    let policy = HostTypePolicy {
        ownership: HostTypeOwnership::HostRoot,
        reflection: HostReflectionPolicy::Metadata,
        path_access: PathAccess::ReadWrite,
    };
    let types = [
        (
            stats,
            "Stats",
            vec![stats_field("hp", Ty::Builtin(BuiltinType::I32), hp_access)],
        ),
        (
            player,
            "Player",
            vec![
                stats_field("baseline", Ty::Host(stats), PathAccess::ReadOnly),
                stats_field("current", Ty::Host(stats), PathAccess::ReadWrite),
            ],
        ),
    ]
    .into_iter()
    .map(|(declaration, name, fields)| {
        DefinitionMetadata::checked(
            context.snapshot(),
            TypeDeclaration {
                declaration,
                definition: TypeDef {
                    name: name.into(),
                    fields,
                    kind: TypeDefKind::Host(policy),
                    generic_params: vec![],
                    bounds: vec![],
                    variants: vec![],
                },
            },
            &Default::default(),
        )
        .unwrap()
    })
    .collect();
    let path = DefinitionMetadata::checked(
        context.snapshot(),
        HostPathDeclaration {
            root: player,
            segments: vec![
                HostPathSegmentDeclaration::Field(baseline),
                HostPathSegmentDeclaration::Field(hp),
            ],
            access: hp_access,
            schema_epoch: 0,
        },
        &Default::default(),
    )
    .unwrap();
    (
        HostRegistrations {
            types,
            paths: vec![],
        },
        path,
    )
}

fn bind_stats_player(decl: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(decl);
    let policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "player" },
        policy.clone(),
        host::callback(policy, |cx, _| {
            let root = cx.runtime().host().root(HostObjectId(1)).unwrap();
            let value = cx.runtime_mut().host_root_value(root).unwrap();
            cx.import(&value)
                .map_err(|error| HostError::new(error.to_string()))
        }),
    );
    bindings
}

#[test]
fn val_baseline_allows_a_committed_write_to_var_hp() {
    let decl = declaration(
        "game",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/stats-mutable-provider.kgr"),
    );
    let (mut schema, path) = stats_schema(&decl, PathAccess::ReadWrite);
    let hp = Arc::new(AtomicI32::new(40));
    let before = hp.clone();
    let read = HostPathAdapter::new()
        .with_read(move |_, _| Ok(ValueView::from(before.load(Ordering::SeqCst))));
    let (mut incomplete, _) = stats_schema(&decl, PathAccess::ReadWrite);
    incomplete.paths.push((path.clone(), read.clone()));
    let error = try_provider_engine(
        Default::default(),
        vec![bind_stats_player(&decl)],
        incomplete,
        false,
    )
    .err()
    .unwrap();
    assert_eq!(error.code(), "KG_RUNTIME_METADATA_CONFLICT");
    assert!(error.to_string().contains("read/write access"), "{error}");
    let target = hp.clone();
    let adapter = read.with_prepare_write(move |_, _, record| {
        let next = record
            .new_value
            .as_i32()
            .ok_or_else(|| HostError::new("expected hp: i32"))?;
        let target = target.clone();
        Ok(PreparedHostPathWrite::new(move || {
            target.store(next, Ordering::SeqCst)
        }))
    });
    schema.paths.push((path, adapter));
    let engine = try_provider_engine(
        Default::default(),
        vec![bind_stats_player(&decl)],
        schema,
        false,
    )
    .unwrap();
    let checked = check(
        &engine,
        "game",
        "write-baseline-hp.kgr",
        include_str!("../../../../../tests/fixtures/embedding/host/write-baseline-hp.kgr"),
    )
    .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let ty = runtime.types().get_by_name("game::Player").unwrap().id;
    let root = runtime
        .register_host_root(HostObjectId(1), ty, HostSchemaEpoch::new(0))
        .unwrap();
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap();
    assert_eq!(hp.load(Ordering::SeqCst), 42);
    let records = runtime.host_dirty_paths();
    let [change] = records.as_slice() else {
        panic!("expected one committed HP change")
    };
    assert_eq!(change.root, root);
    assert_eq!(
        change.old_value.as_ref().and_then(RootedValue::as_i32),
        Some(40)
    );
    assert_eq!(change.new_value.as_i32(), Some(42));
}

#[test]
fn val_stats_fields_reject_replacement_at_the_selected_leaf() {
    let decl = declaration(
        "game",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/stats-readonly-provider.kgr"),
    );
    let (schema, _) = stats_schema(&decl, PathAccess::ReadOnly);
    let engine = try_provider_engine(
        Default::default(),
        vec![NativeBindings::new(&decl)],
        schema,
        false,
    )
    .unwrap();
    let source =
        include_str!("../../../../../tests/fixtures/embedding/host/immutable-stats-fields.kgr");
    let error = check(&engine, "game", "immutable-stats-fields.kgr", source).unwrap_err();
    let EmbeddingError::Diagnostics { diagnostics } = error else {
        panic!("expected assignment diagnostics, got {error:?}")
    };
    for (place, field) in [
        ("target.baseline =", "baseline"),
        ("target.current.hp =", "hp"),
        ("target.baseline.hp =", "hp"),
    ] {
        let start = source.find(place).unwrap();
        let end = start + place.trim_end_matches(" =").len();
        assert!(
            diagnostics.iter().any(|d| {
                d.code == "KG_TYPE_INVALID_ASSIGNMENT_TARGET"
                    && d.message.contains(&format!("`val` field `{field}`"))
                    && d.span
                        .is_some_and(|s| start <= s.range.start && s.range.start < end)
            }),
            "missing immutable field diagnostic for {place}: {diagnostics:?}"
        );
    }
}

#[test]
fn source_host_index_paths_capture_index_before_rhs_across_backends() {
    assert_source_index_path(false);
}

#[test]
fn source_host_field_index_paths_skip_intermediate_reads() {
    assert_source_index_path(true);
}

#[test]
fn source_multi_index_virtual_and_trailing_field_use_one_host_path() {
    let decl = declaration(
        "game",
        &["objects"],
        include_str!("../../../../../tests/fixtures/embedding/host/index-multi-provider.kgr"),
    );
    let definitions = DefinitionContext::new().unwrap();
    let owner = definitions.intern_root(decl.identity()).unwrap();
    let [player, child] = ["Player", "Child"].map(|name| {
        definitions
            .intern_child(owner, DefinitionKind::HostType, name, 0)
            .unwrap()
    });
    let score = definitions
        .intern_child(child, DefinitionKind::Field, "score", 0)
        .unwrap();
    let types = vec![
        score_schema(
            &definitions,
            player,
            "Player",
            HostReflectionPolicy::Metadata,
            vec![],
        ),
        score_schema(
            &definitions,
            child,
            "Child",
            HostReflectionPolicy::Metadata,
            vec![stats_field(
                "score",
                Ty::Builtin(BuiltinType::I32),
                PathAccess::ReadWrite,
            )],
        ),
    ];
    let path = DefinitionMetadata::checked(
        definitions.snapshot(),
        HostPathDeclaration {
            root: player,
            segments: vec![
                HostPathSegmentDeclaration::Index(HostIndexSegmentDeclaration {
                    slot: 1,
                    collection: Ty::Host(player),
                    index: Ty::Builtin(BuiltinType::I32),
                    result: Ty::Host(child),
                    access: PathAccess::ReadWrite,
                }),
                HostPathSegmentDeclaration::Index(HostIndexSegmentDeclaration {
                    slot: 0,
                    collection: Ty::Host(child),
                    index: Ty::Builtin(BuiltinType::I32),
                    result: Ty::Host(child),
                    access: PathAccess::ReadWrite,
                }),
                HostPathSegmentDeclaration::Virtual(HostVirtualSegmentDeclaration {
                    name: "selected".into(),
                    result: Ty::Host(child),
                    access: PathAccess::ReadWrite,
                }),
                HostPathSegmentDeclaration::Field(score),
            ],
            access: PathAccess::ReadWrite,
            schema_epoch: 0,
        },
        &Default::default(),
    )
    .unwrap();
    let trace = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(AtomicI32::new(10));
    let (reads, value) = (trace.clone(), state.clone());
    let (writes, target) = (trace.clone(), state.clone());
    let adapter = HostPathAdapter::new()
        .with_read(move |cx, path| {
            cx.runtime_mut().collect_garbage().unwrap();
            let values = path
                .dynamic_args
                .as_slice()
                .iter()
                .map(|arg| arg.value.as_i32())
                .collect::<Vec<_>>();
            if values != [Some(2), Some(1)] {
                return Err(HostError::new("unexpected indexes"));
            }
            reads.lock().unwrap().push("read");
            Ok(ValueView::from(value.load(Ordering::SeqCst)))
        })
        .with_prepare_write(move |cx, _, record| {
            cx.runtime_mut().collect_garbage().unwrap();
            writes.lock().unwrap().push("prepare");
            let next = record
                .new_value
                .as_i32()
                .ok_or_else(|| HostError::new("expected i32"))?;
            let (writes, target) = (writes.clone(), target.clone());
            Ok(PreparedHostPathWrite::new(move || {
                writes.lock().unwrap().push("commit");
                target.store(next, Ordering::SeqCst);
            }))
        });
    let mut other = path.records().clone();
    for segment in &mut other.segments {
        if let HostPathSegmentDeclaration::Index(index) = segment {
            index.slot = 1 - index.slot;
        }
    }
    let other = DefinitionMetadata::checked(path.definitions().clone(), other, &Default::default())
        .unwrap();
    let make_engine =
        |selected: &DefinitionMetadata<HostPathDeclaration>,
         alternate: Option<&DefinitionMetadata<HostPathDeclaration>>| {
            let mut bindings =
                bind_score_functions(&decl, &trace, &[("first", 1), ("second", 2), ("rhs", 3)]);
            bind_score_methods(
                &mut bindings,
                selected,
                2,
                &[
                    NativePathOperationKind::Read,
                    NativePathOperationKind::Add,
                    NativePathOperationKind::Set,
                ],
            );
            let paths = std::iter::once(selected)
                .chain(alternate)
                .map(|path| (path.clone(), adapter.clone()))
                .collect();
            provider_engine(
                Default::default(),
                vec![bindings],
                HostRegistrations {
                    types: types.clone(),
                    paths,
                },
                false,
            )
        };
    let engine = make_engine(&path, None);
    let source =
        include_str!("../../../../../tests/fixtures/embedding/host/mixed-score-operations.kgr");
    let checked = check(&engine, "game", "multi-index.kgr", source).unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    {
        let decoded =
            KbcArtifact::from_bytes(&artifact.records().to_bytes(artifact.definitions()).unwrap())
                .unwrap();
        let compilation =
            Compilation::from_artifact(decoded, &Default::default(), &Default::default()).unwrap();
        let mut missing = engine.runtime(Default::default());
        let descriptor = missing.resolve_host_path(&path).unwrap();
        missing
            .register_host_path_adapter(descriptor, HostPathAdapter::new())
            .unwrap();
        let error = missing
            .load_program(compilation.program(), Default::default())
            .unwrap_err();
        assert!(error.to_string().contains("read/write access"), "{error}");
        // Both descriptors are present; the same-signature methods select the wrong one.
        let mut wrong = make_engine(&other, Some(&path)).runtime(Default::default());
        assert!(wrong.resolve_host_path(&path).is_ok());
        let error = wrong
            .load_program(compilation.program(), Default::default())
            .unwrap_err();
        assert!(
            error.to_string().contains("native binding differs")
                || error.to_string().contains("native declaration differs"),
            "{error}"
        );
        assert!(trace.lock().unwrap().is_empty());
    }
    let root_module = &artifact.records().program.modules[artifact.records().program.root.index()];
    assert_eq!(root_module.path_declarations.len(), 1);
    assert_eq!(root_module.external_types.len(), 2);
    for (encoded, jit) in [(false, false), (true, false), (true, true)] {
        state.store(10, Ordering::SeqCst);
        trace.lock().unwrap().clear();
        let artifact = if encoded {
            KbcArtifact::from_bytes(&artifact.records().to_bytes(artifact.definitions()).unwrap())
                .unwrap()
        } else {
            artifact.clone()
        };
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        let mut runtime = engine.runtime(context.clone());
        let player = runtime
            .types()
            .get_by_name("game::objects::Player")
            .unwrap()
            .id;
        let root = runtime
            .register_host_root(HostObjectId(1), player, HostSchemaEpoch::new(0))
            .unwrap();
        assert_eq!(runtime.host().path_descriptors().count(), 1);
        let loaded_program =
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
        let report = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &loaded_program,
                    ProgramEntry::Main,
                    &mut backend,
                    &context.cancellation,
                )
                .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                .unwrap();
            runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        } else {
            runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
        }
        .unwrap();
        assert_eq!(report.return_value.as_i32().unwrap(), 13);
        assert_eq!(state.load(Ordering::SeqCst), 13);
        assert_eq!(
            *trace.lock().unwrap(),
            [
                "make", "first", "second", "rhs", "read", "prepare", "commit", "read"
            ]
        );
        let dirty = runtime.host_dirty_paths();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].root, root);
        assert_eq!(
            dirty[0].descriptor_id,
            runtime.resolve_host_path(&path).unwrap()
        );
        assert_eq!(dirty[0].operation, HostPathOperation::Modify(BinaryOp::Add));
        assert_eq!(
            dirty[0].old_value.as_ref().and_then(RootedValue::as_i32),
            Some(10)
        );
        assert_eq!(dirty[0].new_value.as_i32(), Some(13));
        assert_eq!(
            dirty[0]
                .dynamic_args
                .as_slice()
                .iter()
                .map(|arg| arg.value.as_i32())
                .collect::<Vec<_>>(),
            [Some(2), Some(1)]
        );
        if encoded && !jit {
            runtime
                .execute(&loaded, ProgramEntry::Export("replace"), &[], &context)
                .unwrap();
            assert_eq!(state.load(Ordering::SeqCst), 21);
            let dirty = runtime.host_dirty_paths();
            assert_eq!(dirty.len(), 2);
            assert_eq!(dirty[1].operation, HostPathOperation::Set);
            assert_eq!(
                dirty[1].old_value.as_ref().and_then(RootedValue::as_i32),
                Some(13)
            );
            assert_eq!(dirty[1].new_value.as_i32(), Some(21));
        }
    }
}

#[test]
fn source_host_writes_commit_after_rhs_and_preserve_completed_rhs_effects_on_failure() {
    for rebind in [false, true] {
        for (op, rhs_value, after_rhs, deleted, expected) in [
            ("=", 2, 100, false, Some(2)),
            ("+=", 2, 100, false, Some(102)),
            ("/=", 0, 100, false, None),
            ("+=", 1, i32::MAX, false, None),
            ("+=", 2, 100, true, None),
        ] {
            let text = if rebind {
                format!(
                    "use left as api; fn main() {{ var target = api::make(); target.related.count {op} if true {{ target = api::make(); api::rhs() }} else {{ 0 }}; }}"
                )
            } else {
                format!(
                    "use left as api; fn main() {{ api::make().related.count {op} api::rhs(); }}"
                )
            };
            let schema = NominalSchema::new(
                include_str!(
                    "../../../../../tests/fixtures/embedding/host/nominal-write-provider.kgr"
                ),
                Some(PathAccess::ReadWrite),
            );
            let mut bindings = schema.bindings();
            let trace = Arc::new(Mutex::new(Vec::new()));
            let state = Arc::new(AtomicI32::new(10));
            let removed = Arc::new(AtomicBool::new(false));
            let root_calls = Arc::new(AtomicUsize::new(0));
            let make_policy = HostCallPolicy {
                passing: vec![],
                effects: HostFunctionEffects {
                    may_allocate: true,
                    ..Default::default()
                },
            };
            let (calls, times) = (trace.clone(), root_calls.clone());
            bind_host(
                &mut bindings,
                NativeTarget::Function { name: "make" },
                make_policy.clone(),
                host::callback(make_policy, move |cx, _| {
                    calls.lock().unwrap().push("root");
                    let object = if times.fetch_add(1, Ordering::SeqCst) == 0 {
                        7
                    } else {
                        8
                    };
                    let root = cx.runtime().host().root(HostObjectId(object)).unwrap();
                    let root = cx.runtime_mut().host_root_value(root).unwrap();
                    cx.import(&root)
                        .map_err(|error| HostError::new(error.to_string()))
                }),
            );
            let rhs_policy = HostCallPolicy {
                passing: vec![],
                effects: HostFunctionEffects {
                    may_mutate_host_state: true,
                    ..Default::default()
                },
            };
            let (calls, value, absent) = (trace.clone(), state.clone(), removed.clone());
            bind_host(
                &mut bindings,
                NativeTarget::Function { name: "rhs" },
                rhs_policy.clone(),
                host::callback(rhs_policy, move |_, _| {
                    calls.lock().unwrap().push("rhs");
                    value.store(after_rhs, Ordering::SeqCst);
                    absent.store(deleted, Ordering::SeqCst);
                    Ok(ValueView::from(rhs_value))
                }),
            );
            let (reads, value, absent) = (trace.clone(), state.clone(), removed.clone());
            let (writes, target) = (trace.clone(), state.clone());
            let adapter = HostPathAdapter::new()
                .with_read(move |cx, path| {
                    assert_eq!(
                        path.root,
                        cx.runtime().host().root(HostObjectId(7)).unwrap()
                    );
                    reads.lock().unwrap().push("read");
                    if absent.load(Ordering::SeqCst) {
                        return Err(HostError::new("target removed by RHS"));
                    }
                    Ok(ValueView::from(value.load(Ordering::SeqCst)))
                })
                .with_prepare_write(move |context, _, record| {
                    writes.lock().unwrap().push("prepare");
                    context.runtime_mut().collect_garbage().unwrap();
                    let next = record
                        .new_value
                        .as_i32()
                        .ok_or_else(|| HostError::new("expected i32"))?;
                    let (writes, target) = (writes.clone(), target.clone());
                    Ok(PreparedHostPathWrite::new(move || {
                        writes.lock().unwrap().push("commit");
                        target.store(next, Ordering::SeqCst);
                    }))
                });
            let engine = schema.engine(bindings, Some(adapter)).unwrap();
            let artifact = schema.artifact(&engine, "write.kgr", &text);
            for (encoded, jit) in [(false, false), (true, false), (true, true)] {
                let artifact = if encoded {
                    KbcArtifact::from_bytes(
                        &artifact.records().to_bytes(artifact.definitions()).unwrap(),
                    )
                    .unwrap()
                } else {
                    artifact.clone()
                };
                let context = ExecutionContext {
                    jit_policy: if jit {
                        JitPolicy::Enabled
                    } else {
                        JitPolicy::Disabled
                    },
                    ..Default::default()
                };
                let mut runtime = engine.runtime(context.clone());
                trace.lock().unwrap().clear();
                state.store(10, Ordering::SeqCst);
                removed.store(false, Ordering::SeqCst);
                root_calls.store(0, Ordering::SeqCst);
                let ty = runtime.types().get_by_name("left::Item").unwrap().id;
                runtime
                    .register_host_root(HostObjectId(7), ty, HostSchemaEpoch::new(0))
                    .unwrap();
                runtime
                    .register_host_root(HostObjectId(8), ty, HostSchemaEpoch::new(0))
                    .unwrap();
                let loaded_program =
                    Compilation::from_artifact(artifact, &Default::default(), &Default::default())
                        .unwrap();
                let loaded = runtime
                    .load_program(loaded_program.program(), Default::default())
                    .unwrap();
                runtime.collect_garbage().unwrap();
                let roots = runtime.gc_stats().root_registrations;
                let result = if jit {
                    let mut backend = CraneliftBackend::for_host().unwrap();
                    let prepared = {
                        let native_code = NativeCompiler::default().prepare(
                            &loaded_program,
                            ProgramEntry::Main,
                            &mut backend,
                            &context.cancellation,
                        );
                        native_code
                            .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                    }
                    .unwrap();
                    runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
                } else {
                    runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
                };
                if let Some(expected) = expected {
                    result.unwrap();
                    assert_eq!(state.load(Ordering::SeqCst), expected);
                    assert_eq!(
                        *trace.lock().unwrap(),
                        if rebind {
                            vec!["root", "root", "rhs", "read", "prepare", "commit"]
                        } else {
                            vec!["root", "rhs", "read", "prepare", "commit"]
                        }
                    );
                    let records = runtime.host_dirty_paths();
                    assert_eq!(records.len(), 1);
                    assert_eq!(
                        records[0].old_value.as_ref().and_then(RootedValue::as_i32),
                        Some(after_rhs)
                    );
                    assert_eq!(records[0].new_value.as_i32(), Some(expected));
                } else {
                    assert!(result.is_err());
                    assert_eq!(state.load(Ordering::SeqCst), after_rhs);
                    assert_eq!(
                        *trace.lock().unwrap(),
                        if rebind {
                            vec!["root", "root", "rhs", "read"]
                        } else {
                            vec!["root", "rhs", "read"]
                        }
                    );
                    assert!(runtime.host_dirty_paths().is_empty());
                }
                assert!(runtime.execution_root().is_none());
                runtime.collect_garbage().unwrap();
                assert_eq!(runtime.gc_stats().root_registrations, roots);
            }
        }
    }
}
