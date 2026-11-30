use super::engine_sessions::{select_provider, single_provider};
use crate::{
    BytecodeArtifact,
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
    error::EmbeddingError,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, map::DefinitionContext, metadata::DefinitionMetadata},
};
use kagari_runtime::{
    error::RuntimeError,
    host::HostError,
    native::{assembly::authoring::PendingBinding, host},
};
use kagari_source::{
    identity::FileId,
    source_database::{SourceLayer, SourceSnapshot},
};
use kagari_types::declaration::host::{HostCallPolicy, HostPassingStyle};
use std::sync::{Arc, Mutex};

fn compile(engine: &KagariEngine, root: FileId) -> DefinitionMetadata<BytecodeArtifact> {
    compile_snapshot(engine, engine.source_snapshot(), root)
}

fn compile_snapshot(
    engine: &KagariEngine,
    source: SourceSnapshot,
    root: FileId,
) -> DefinitionMetadata<BytecodeArtifact> {
    let checked = engine
        .compile_snapshot(source, root, &Default::default())
        .unwrap();
    engine.emit_artifact(&checked, Default::default()).unwrap()
}

fn insert(engine: &KagariEngine, name: &str, text: &str) -> FileId {
    let source = format!("mem://{name}");
    engine
        .bind_module(
            &source,
            ModuleIdentity {
                package: PackageId("pkg".into()),
                path: vec![name.into()],
            },
        )
        .unwrap();
    engine
        .set_source(&source, text.into(), SourceLayer::Base)
        .unwrap()
}

fn host_fixture() -> (KagariEngine, FileId, ExecutionContext, Arc<Mutex<Vec<i32>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let declaration = ModuleDecl::from_source(
        ModuleIdentity {
            package: PackageId("trace".into()),
            path: vec![],
        },
        include_str!("../../../tests/fixtures/embedding/source-modules/trace.kgr"),
    )
    .unwrap();
    let mut bindings = NativeBindings::new(&declaration);
    let record_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::Owned],
        effects: Default::default(),
    };
    let configured = record_policy.clone();
    bindings
        .bind_contract(
            NativeTarget::Function { name: "record" },
            move |signature, _| {
                DefinitionMetadata::checked(
                    signature.definitions().clone(),
                    NativeCallableContract {
                        host_policy: Some(configured),
                        ..Default::default()
                    },
                    &CancellationToken::default(),
                )
                .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
            },
            PendingBinding::implementation(host::callback(record_policy, move |_, args| {
                let value = args[0]
                    .as_i32()
                    .ok_or_else(|| HostError::new("record expects i32"))?;
                recorded.lock().unwrap().push(value);
                Ok(args[0])
            })),
        )
        .unwrap();
    let engine = single_provider(bindings);
    insert(
        &engine,
        "shared",
        "use trace; pub fn value() -> i32 { trace::record(1); 21 }",
    );
    insert(
        &engine,
        "left",
        "use trace; use pkg::shared::value; pub fn left() -> i32 { trace::record(2); value() }",
    );
    insert(
        &engine,
        "right",
        "use trace; use pkg::shared; pub fn right() -> i32 { trace::record(3); 21 }",
    );
    let root = insert(
        &engine,
        "root",
        "use trace; use pkg::left::left; use pkg::right::right; fn main() -> i32 { trace::record(4); left() + right() }",
    );
    let context = ExecutionContext {
        ..Default::default()
    };
    (engine, root, context, calls)
}

fn compile_with_trace(engine: &KagariEngine, root: FileId) -> DefinitionMetadata<BytecodeArtifact> {
    let source = select_provider(
        engine.source_snapshot(),
        &PackageId("pkg".into()),
        "trace",
        &PackageId("trace".into()),
    );
    compile_snapshot(engine, source, root)
}

mod blanket_traits;
mod execution;
mod implementations;
mod imports;
mod registered_forwarding;
