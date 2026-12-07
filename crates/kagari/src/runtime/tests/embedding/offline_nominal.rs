use super::providers::{bind_host, check, declaration, provider_engine};
#[cfg(feature = "native")]
use crate::program::native::NativeCompiler;
use crate::test_support::execution::prepare_source_jit;
use crate::{
    context::{ExecutionContext, JitPolicy},
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::ArtifactOptions,
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
    error::EmbeddingError,
    program::Compilation,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId};
use kagari_bytecode::{artifact::KbcArtifact, program::verify_program};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_runtime::{
    host::{HostError, HostObjectId, HostPathAdapter, HostSchemaEpoch, PreparedHostPathWrite},
    module::entry::ProgramEntry,
    native::{assembly::authoring::PendingBinding, host, installation::source::HostRegistrations},
    value::view::ValueView,
};
use kagari_source::source_database::SourceLayer;

use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostPassingStyle,
        HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
    },
    path::{
        HostIndexSegmentDeclaration, HostPathDeclaration, HostPathSegmentDeclaration,
        NativePathOperation, NativePathOperationKind,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI32, Ordering},
};

fn bind_score_methods(
    bindings: &mut NativeBindings<'_>,
    path: &HostPathDeclaration,
    indices: usize,
    kinds: &[NativePathOperationKind],
) {
    for &kind in kinds {
        let method = match kind {
            NativePathOperationKind::Read => "read_score",
            NativePathOperationKind::Add => "add_score",
            NativePathOperationKind::Set => "set_score",
        };
        let write = kind != NativePathOperationKind::Read;
        let path = path.clone();
        bindings
            .bind_contract(
                NativeTarget::ImplMethod {
                    header: "impl Player",
                    method,
                },
                move |_, _| {
                    Ok(NativeCallableContract {
                        host_policy: Some(HostCallPolicy {
                            passing: vec![
                                HostPassingStyle::Owned;
                                1 + indices + usize::from(write)
                            ],
                            effects: HostFunctionEffects {
                                may_call_host_services: true,
                                may_mutate_host_state: write,
                                may_allocate: true,
                                may_trap: true,
                                ..Default::default()
                            },
                        }),
                        path_operation: Some(NativePathOperation { path, kind }),
                        ..Default::default()
                    })
                },
                PendingBinding::path_operation(),
            )
            .unwrap();
    }
}

fn score_schema(
    declaration: DefinitionId,
    name: &str,
    reflect: HostReflectionPolicy,
    fields: Vec<FieldDef>,
) -> TypeDeclaration {
    TypeDeclaration {
        declaration,
        definition: TypeDef {
            name: name.into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: reflect,
                path_access: PathAccess::ReadWrite,
            }),
            fields,
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
        },
    }
}

fn bind_score_functions<'a>(
    decl: &'a ModuleDecl,
    trace: &Arc<Mutex<Vec<&'static str>>>,
    scalars: &[(&'static str, i32)],
) -> NativeBindings<'a> {
    let mut bindings = NativeBindings::new(decl);
    let make_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let calls = trace.clone();
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "make" },
        make_policy.clone(),
        host::callback(make_policy, move |cx, _| {
            calls.lock().unwrap().push("make");
            let root = cx.runtime().host().root(HostObjectId(1)).unwrap();
            let root = cx.runtime_mut().host_root_value(root).unwrap();
            cx.import(&root)
                .map_err(|error| HostError::new(error.to_string()))
        }),
    );
    for &(name, result) in scalars {
        let policy = HostCallPolicy {
            passing: vec![],
            effects: Default::default(),
        };
        let calls = trace.clone();
        bind_host(
            &mut bindings,
            NativeTarget::Function { name },
            policy.clone(),
            host::callback(policy, move |_, _| {
                calls.lock().unwrap().push(name);
                Ok(ValueView::from(result))
            }),
        );
    }
    bindings
}

fn assert_source_index_path(field_prefix: bool) {
    let decl = declaration(
        "game",
        &[],
        if field_prefix {
            include_str!("../../../../tests/fixtures/embedding/host/index-field-provider.kgr")
        } else {
            include_str!("../../../../tests/fixtures/embedding/host/index-direct-provider.kgr")
        },
    );
    let owner = DefinitionId::root(decl.identity().clone()).unwrap();
    let player = owner.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let array = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    let mut fields = vec![];
    let mut segments = vec![];
    if field_prefix {
        let scores = player.child(DefinitionKind::Field, "scores", 0).unwrap();
        segments.push(HostPathSegmentDeclaration::Field(scores));
        fields.push(FieldDef {
            name: "scores".into(),
            ty: array.clone(),
            visibility: Visibility::Public,
            mutable: true,
            host_policy: Some(HostFieldPolicy {
                readable: true,
                path_access: PathAccess::ReadWrite,
            }),
        });
    }
    let schema = score_schema(
        player.clone(),
        "Player",
        HostReflectionPolicy::Hidden,
        fields,
    );
    segments.push(HostPathSegmentDeclaration::Index(
        HostIndexSegmentDeclaration {
            slot: 0,
            collection: if field_prefix {
                array
            } else {
                Ty::host(player.clone())
            },
            index: Ty::builtin(BuiltinType::I32),
            result: Ty::builtin(BuiltinType::I32),
            access: PathAccess::ReadWrite,
        },
    ));
    let path = HostPathDeclaration {
        root: player,
        segments,
        access: PathAccess::ReadWrite,
        schema_epoch: 0,
    };
    let trace = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(AtomicI32::new(10));
    let mut bindings = bind_score_functions(&decl, &trace, &[("index", 1), ("rhs", 2)]);
    let (reads, value) = (trace.clone(), state.clone());
    let (writes, target) = (trace.clone(), state.clone());
    let adapter = HostPathAdapter::new()
        .with_read(move |_, path| {
            if path.dynamic_args.as_slice()[0].value.as_i32() != Some(1) {
                return Err(HostError::new("unexpected index"));
            }
            reads.lock().unwrap().push("read");
            Ok(ValueView::from(value.load(Ordering::SeqCst)))
        })
        .with_prepare_write(move |_, _, record| {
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
    bind_score_methods(
        &mut bindings,
        &path,
        1,
        &[NativePathOperationKind::Read, NativePathOperationKind::Add],
    );
    let engine = provider_engine(
        Default::default(),
        vec![bindings],
        HostRegistrations {
            types: vec![schema],
            paths: vec![(path, adapter)],
        },
        false,
    );
    let source =
        include_str!("../../../../tests/fixtures/embedding/host/index-score-operations.kgr");
    let checked = check(&engine, "game", "host-index.kgr", source).unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let error = check(
        &engine,
        "game",
        "invalid-host-index.kgr",
        "use game as api; fn main() -> i32 { api::make().read_score(true) }",
    )
    .unwrap_err();
    let EmbeddingError::Diagnostics { diagnostics } = error else {
        panic!("expected an index argument diagnostic, got {error:?}");
    };
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == "KG_TYPE_ARGUMENT_TYPE_MISMATCH"),
        "{diagnostics:?}"
    );
    for (encoded, jit) in [(false, false), (true, false), (false, true)] {
        trace.lock().unwrap().clear();
        state.store(10, Ordering::SeqCst);
        let artifact = if encoded {
            KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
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
        let ty = runtime.types().get_by_name("game::Player").unwrap().id;
        runtime
            .register_host_root(HostObjectId(1), ty, HostSchemaEpoch::new(0))
            .unwrap();
        let program = if jit {
            prepare_source_jit(&engine, &checked)
        } else {
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
        };
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        let report = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &program,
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
        assert_eq!(report.return_value.as_i32().unwrap(), 12);
        assert_eq!(state.load(Ordering::SeqCst), 12);
        assert_eq!(
            *trace.lock().unwrap(),
            ["make", "index", "rhs", "read", "prepare", "commit", "read"]
        );
    }
}

mod handles;
mod paths;
mod schema;
mod traits;

/// Verify the fixture before editing the executable records.
fn adopt_artifact(artifact: KbcArtifact) -> KbcArtifact {
    verify_program(&artifact.program, &Default::default()).unwrap();
    artifact
}
