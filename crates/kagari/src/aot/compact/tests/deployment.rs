use super::{Directory, OVERFLOW, ROOT, emit, widen_first_load};
use crate::{aot::tests::link, program::aot::AotBuild};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    artifact::CompactArtifact,
    native::scalar::{self, ScalarSink},
    verify::VerifiedCompactProgram,
};
use kagari_codegen::{diagnostic::BackendCompileError, object::ObjectBackend};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::ids::FunctionRef;
use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

const CONSUMER: &str = "kagari-compact-aot-witness";

#[test]
#[ignore = "builds and runs a standalone Windows consumer; requires lld-link"]
fn compact_dll_executes_in_a_loader_only_process() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = Directory::new();
    let bundle = dir.0.join("bundle");
    let overflow = dir.0.join("overflow");
    publish(&bundle, ROOT, false);
    publish(&overflow, OVERFLOW, true);
    let consumer = dir.0.join("consumer");
    fs::create_dir(&consumer).unwrap();
    let manifest = consumer.join("Cargo.toml");
    fs::write(
        &manifest,
        format!(
            r#"[workspace]
[package]
name = "{CONSUMER}"
version = "0.0.0"
edition = "2024"
[[bin]]
name = "{CONSUMER}"
path = "consumer.rs"
[dependencies]
kagari = {{ path = "../../../crates/kagari", default-features = false, features = ["aot-load"] }}
kagari-base = {{ path = "../../../crates/kagari-base" }}
kagari-runtime = {{ path = "../../../crates/kagari-runtime" }}
[profile.dev]
opt-level = 1
"#
        ),
    )
    .unwrap();
    fs::write(consumer.join("consumer.rs"), include_str!("consumer.rs")).unwrap();
    fs::copy(workspace.join("Cargo.lock"), consumer.join("Cargo.lock")).unwrap();
    let mut graph = Command::new(env!("CARGO"));
    graph
        .args([
            "tree",
            "--offline",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--manifest-path",
        ])
        .arg(&manifest);
    let graph = checked(&mut graph);
    let forbidden = [
        "kagari-source",
        "kagari-core-source",
        "kagari-std-source",
        "kagari-syntax",
        "kagari-hir",
        "kagari-sema",
        "kagari-compiler",
        "kagari-mir",
        "kagari-codegen",
        "kagari-codegen-cranelift",
    ];
    let graph = String::from_utf8(graph.stdout).unwrap();
    for name in graph
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        assert!(
            !forbidden.contains(&name) && !name.starts_with("cranelift-"),
            "compiler dependency in the standalone host: {name}"
        );
    }
    let target = workspace.join("target");
    checked(
        Command::new(env!("CARGO"))
            .args(["build", "--locked", "--offline", "--manifest-path"])
            .arg(manifest)
            .arg("--target-dir")
            .arg(&target),
    );
    let system = env::var_os("SystemRoot").expect("Windows system root");
    let output = checked(
        Command::new(target.join("debug").join(format!("{CONSUMER}.exe")))
            .arg(bundle)
            .arg(overflow)
            .env("PATH", Path::new(&system).join("System32")),
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "Compact DLL VM: 42; integer overflow at Compact word PC 4"
    );
}

fn publish(destination: &Path, source: &str, widen_load: bool) {
    let cancel = CancellationToken::default();
    let mut draft = emit(source, &cancel);
    let entry = draft.exports.entry.as_ref().expect("fixture entry");
    let id = FunctionRef::new(
        draft
            .functions
            .iter()
            .position(|body| body.identity.named_declaration() == Some(entry))
            .unwrap(),
    );
    if widen_load {
        // Keep the trap PC distinct from the decoded instruction ordinal.
        widen_first_load(&mut draft, id);
    }
    let program = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let backend = CraneliftBackend::for_aot().unwrap();
    let product = backend
        .emit_compact_object(id, |sink| {
            scalar::project(
                &program,
                id,
                &cancel,
                sink,
                &ScalarSink {
                    slot: |sink, ty| sink.slot(ty),
                    poll: |sink, pc| sink.poll(pc),
                    constant: |sink, dst, value| sink.constant(dst, value),
                    copy: |sink, dst, src| sink.copy(dst, src),
                    binary: |sink, pc, op, dst, lhs, rhs| sink.binary_i32(pc, op, dst, lhs, rhs),
                    reject: |error| BackendCompileError::unsupported(error.to_string()),
                },
            )
        })
        .unwrap();
    let artifact = CompactArtifact::from_verified(program, &cancel).unwrap();
    let build = AotBuild::from_object(artifact, backend.configuration(), product, &cancel).unwrap();
    build.publish(destination, &cancel, link).unwrap();
}

fn checked(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    output
}
