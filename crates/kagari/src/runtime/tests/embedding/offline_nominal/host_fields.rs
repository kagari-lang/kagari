use super::schema::NominalSchema;
use crate::{
    context::{ExecutionContext, JitPolicy},
    engine::source_bindings::{NativeBindings, NativeTarget},
    error::EmbeddingError,
    program::{Program, native::legacy::NativeCompiler},
    runtime::tests::embedding::providers::{
        bind_host, check, declaration, host_type, provider_engine,
    },
    test_support::execution::prepare_source_jit,
};

use kagari_bytecode::artifact::KbcArtifact;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::declarations::{
    FieldDef,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostPassingStyle,
        HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::{
    error::RuntimeErrorKind,
    host::{
        HostError, HostObjectId, HostSchemaEpoch,
        fields::{HostFieldBinding, PreparedHostFieldWrite},
    },
    module::entry::ProgramEntry,
    native::{host, installation::source::HostRegistrations},
    value::view::ValueView,
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI32, Ordering},
};

const PARENT: HostObjectId = HostObjectId(7);
const OTHER_PARENT: HostObjectId = HostObjectId(8);
const CHILD: HostObjectId = HostObjectId(17);
const OTHER_CHILD: HostObjectId = HostObjectId(18);

#[derive(Default)]
struct FieldState {
    count: AtomicI32,
    other_count: AtomicI32,
    calls: Mutex<Vec<&'static str>>,
}

impl FieldState {
    fn record(&self, event: &'static str) {
        self.calls.lock().unwrap().push(event);
    }

    fn take_calls(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

fn bind_field_functions(bindings: &mut NativeBindings<'_>, state: &Arc<FieldState>) {
    let policy = HostCallPolicy {
        passing: vec![HostPassingStyle::Owned],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let make = state.clone();
    bind_host(
        bindings,
        NativeTarget::Function { name: "make" },
        policy.clone(),
        host::callback(policy, move |cx, args| {
            let id = match args[0].as_i32() {
                Some(7) => {
                    make.record("parent");
                    PARENT
                }
                Some(8) => {
                    make.record("other parent");
                    OTHER_PARENT
                }
                _ => panic!("unexpected parent ID"),
            };
            let root = cx.runtime().host().root(id).unwrap();
            let value = cx.runtime_mut().host_root_value(root).unwrap();
            cx.import(&value)
                .map_err(|error| HostError::new(error.to_string()))
        }),
    );
    let policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_mutate_host_state: true,
            ..Default::default()
        },
    };
    let rhs = state.clone();
    bind_host(
        bindings,
        NativeTarget::Function { name: "rhs" },
        policy.clone(),
        host::callback(policy, move |_, _| {
            rhs.record("rhs");
            rhs.count.store(100, Ordering::SeqCst);
            Ok(ValueView::from(42))
        }),
    );
    let policy = HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow],
        effects: Default::default(),
    };
    bind_host(
        bindings,
        NativeTarget::Function { name: "readonly" },
        policy.clone(),
        host::callback(policy, |_, args| Ok(args[0])),
    );
}

fn related_binding(state: &Arc<FieldState>) -> HostFieldBinding {
    let state = state.clone();
    HostFieldBinding::new(move |cx, root| {
        let id = match root.object_id() {
            PARENT => {
                state.record("child");
                CHILD
            }
            OTHER_PARENT => {
                state.record("other child");
                OTHER_CHILD
            }
            _ => panic!("unexpected parent"),
        };
        let child = cx.runtime().host().root(id).unwrap();
        let value = cx.runtime_mut().host_root_value(child).unwrap();
        cx.import(&value)
            .map_err(|error| HostError::new(error.to_string()))
    })
}

fn count_binding(state: &Arc<FieldState>) -> HostFieldBinding {
    let read = state.clone();
    let write = state.clone();
    HostFieldBinding::new(move |cx, root| {
        cx.runtime_mut().collect_garbage().unwrap();
        let count = match root.object_id() {
            CHILD => {
                read.record("read");
                &read.count
            }
            OTHER_CHILD => {
                read.record("read other");
                &read.other_count
            }
            _ => panic!("expected a separately registered child"),
        };
        Ok(ValueView::from(count.load(Ordering::SeqCst)))
    })
    .with_setter(move |cx, root, value| {
        assert_eq!(
            root.object_id(),
            CHILD,
            "the receiver was evaluated before RHS rebinding"
        );
        assert_eq!(
            write.count.load(Ordering::SeqCst),
            100,
            "RHS effects must precede preparation"
        );
        write.record("prepare");
        cx.runtime_mut().collect_garbage().unwrap();
        let next = value.as_i32().unwrap();
        if next == 43 {
            return Err(HostError::new("child declined the write"));
        }
        let write = write.clone();
        Ok(PreparedHostFieldWrite::new(move || {
            write.count.store(next, Ordering::SeqCst);
            write.record("commit");
        }))
    })
}

#[test]
fn source_host_fields_capture_the_root_and_resolve_the_child_at_commit() {
    let schema = NominalSchema::new(
        include_str!("../../../../../tests/fixtures/embedding/host/nominal-write-provider.kgr"),
        true,
    );
    let state = Arc::new(FieldState::default());
    let bindings = || {
        let mut bindings = schema.bindings();
        bind_field_functions(&mut bindings, &state);
        bindings
    };
    let related = schema.related_field();
    let count = schema.count_field();
    let Err(error) = schema.engine(
        bindings(),
        vec![(
            count.clone(),
            HostFieldBinding::new(|_, _| panic!("unmatched getter")),
        )],
    ) else {
        panic!("a mutable field requires a prepared setter");
    };
    assert_eq!(error.code(), "KG_RUNTIME_METADATA_CONFLICT");
    assert!(
        error
            .to_string()
            .contains("setter does not match declared writability"),
        "{error}"
    );
    assert!(state.take_calls().is_empty());

    let engine = schema
        .engine(
            bindings(),
            vec![
                (related.clone(), related_binding(&state)),
                (count.clone(), count_binding(&state)),
            ],
        )
        .unwrap();
    let cancel = Default::default();
    let checked = schema.check(
        &engine,
        "write-related-count.kgr",
        include_str!("../../../../../tests/fixtures/embedding/host/write-related-count.kgr"),
    );
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let required = &decoded.program.modules[decoded.program.root.index()];
    assert_eq!(required.host_fields.len(), 2);
    assert!(required.host_fields.contains(&related) && required.host_fields.contains(&count));
    let expected = schema.required_types();
    assert_eq!(required.external_types.len(), expected.len());
    assert!(
        expected
            .iter()
            .all(|ty| required.external_types.contains(ty))
    );
    let program = Program::from_artifact(decoded, &Default::default(), &cancel).unwrap();
    assert!(program.bytecode().source_package().is_none());

    let unbound = schema
        .engine(bindings(), vec![(related, related_binding(&state))])
        .unwrap();
    let mut wrong_runtime = unbound.runtime(Default::default());
    let before = wrong_runtime.modules().loaded_count();
    let error = wrong_runtime
        .load_program(&program, Default::default())
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error
            .to_string()
            .contains("Host field is not declared for binding"),
        "{error}"
    );
    assert_eq!(wrong_runtime.modules().loaded_count(), before);
    assert!(state.take_calls().is_empty());

    for jit in [false, true] {
        state.count.store(10, Ordering::SeqCst);
        state.other_count.store(13, Ordering::SeqCst);
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        let mut runtime = engine.runtime(context.clone());
        for (name, ids) in [
            ("left::Item", [PARENT, OTHER_PARENT]),
            ("right::Item", [CHILD, OTHER_CHILD]),
        ] {
            let ty = runtime.types().get_by_name(name).unwrap().id;
            for id in ids {
                runtime
                    .register_host_root(id, ty, HostSchemaEpoch::new(0))
                    .unwrap();
            }
        }
        let compiled = jit.then(|| prepare_source_jit(&engine, &checked));
        let program = compiled
            .as_ref()
            .map_or(&program, |compiled| compiled.program());
        let loaded = runtime.load_program(program, Default::default()).unwrap();
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let report = if let Some(compiled) = compiled {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &compiled,
                    ProgramEntry::Main,
                    &mut backend,
                    &context.cancellation,
                )
                .and_then(|code| code.install(&mut runtime, &loaded))
                .unwrap();
            runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        } else {
            runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
        }
        .unwrap();
        assert_eq!(report.return_value.as_i32(), Some(4213));
        assert_eq!(state.count.load(Ordering::SeqCst), 42);
        assert_eq!(state.other_count.load(Ordering::SeqCst), 13);
        assert_eq!(
            state.take_calls(),
            [
                "parent",
                "other parent",
                "rhs",
                "child",
                "prepare",
                "commit",
                "child",
                "read",
                "other child",
                "read other"
            ]
        );
        drop(report);

        if !jit {
            let report = runtime
                .execute(&loaded, ProgramEntry::Export("early_return"), &[], &context)
                .unwrap();
            assert_eq!(report.return_value.as_i32(), Some(9));
            assert_eq!(state.count.load(Ordering::SeqCst), 100);
            assert_eq!(state.take_calls(), ["parent", "rhs"]);
            drop(report);

            let error = runtime
                .execute(&loaded, ProgramEntry::Export("declined"), &[], &context)
                .unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
            assert!(
                error.to_string().contains("child declined the write"),
                "{error}"
            );
            assert_eq!(state.count.load(Ordering::SeqCst), 100);
            assert_eq!(state.take_calls(), ["parent", "rhs", "child", "prepare"]);

            let error = runtime
                .execute(
                    &loaded,
                    ProgramEntry::Export("write_readonly"),
                    &[],
                    &context,
                )
                .unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
            assert!(
                error.to_string().contains("host root handle is readonly"),
                "{error}"
            );
            assert_eq!(state.count.load(Ordering::SeqCst), 100);
            assert_eq!(state.take_calls(), ["parent", "child", "read"]);
        }
        assert!(runtime.execution_root().is_none());
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);
    }
}

#[test]
fn val_host_fields_reject_replacement_at_the_selected_leaf() {
    let decl = declaration(
        "game",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/stats-readonly-provider.kgr"),
    );
    let policy = HostTypePolicy {
        ownership: HostTypeOwnership::HostRoot,
        reflection: HostReflectionPolicy::Hidden,
    };
    let field = |name: &str, ty, mutable| FieldDef {
        name: name.into(),
        ty,
        mutable,
        visibility: Visibility::Public,
        host_policy: Some(HostFieldPolicy { readable: true }),
    };
    let mut stats = host_type(&decl, "Stats", policy);
    stats
        .definition
        .fields
        .push(field("hp", Ty::builtin(BuiltinType::I32), false));
    let mut player = host_type(&decl, "Player", policy);
    let stats_ty = Ty::host(stats.declaration.clone());
    player.definition.fields.extend([
        field("baseline", stats_ty.clone(), false),
        field("current", stats_ty, true),
    ]);
    let engine = provider_engine(
        Default::default(),
        vec![NativeBindings::new(&decl)],
        HostRegistrations {
            types: vec![stats, player],
            fields: vec![],
        },
        false,
    );
    let source =
        include_str!("../../../../../tests/fixtures/embedding/host/immutable-stats-fields.kgr");
    let error = check(&engine, "game", "immutable-stats-fields.kgr", source).unwrap_err();
    let EmbeddingError::Diagnostics { diagnostics } = error else {
        panic!("expected assignment diagnostics, got {error:?}");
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
