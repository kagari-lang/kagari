//! Actual command/output contracts; semantic rule cases live in kagari-lint.

use kagari::{
    BytecodeArtifact,
    context::ExecutionContext,
    engine::{KagariEngine, source::ArtifactOptions},
    error::EmbeddingError,
    program::Program,
    runtime::LoadOptions,
};
use kagari_bytecode::artifact::ArtifactCompatibility;
use kagari_common::identity::MAX_IDENTITY_PATH_BYTES;
use kagari_package::{
    filesystem::FilesystemSources,
    project::{ProjectInputs, ProjectOptions},
    snapshot::ProgramInputs,
    workspace::MemberSelection,
};
use kagari_runtime::{
    error::RuntimeErrorKind,
    execution::owned::DriveResult,
    host::HostError,
    module::entry::ProgramEntry,
    task::{CancellationCause, drive::TaskDriveResult},
    value::carriers::RootedValue,
};
use kagari_stdlib::{io, portable};
use serde_json::{Value as JsonValue, from_slice};
use std::{
    fs,
    num::NonZeroUsize,
    process::Output,
    sync::Arc,
    task::{Context, Waker},
};

mod support;
mod ui;

use support::Project;

fn records(output: &Output) -> Vec<JsonValue> {
    output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| from_slice(line).unwrap())
        .collect()
}

#[test]
fn std_io_writes_exact_stdout_from_source_and_artifact() {
    let project = Project::new();
    project.write("output.kgr", include_str!("fixtures/std-io.kgr"));

    let output = project.run(&["run", "output.kgr"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, "hello 😀 from std::io\ndone".as_bytes());

    let emitted = project.run(&["emit", "output.kgr", "-o", "output.kbc"]);
    assert!(emitted.status.success(), "{emitted:?}");
    assert!(!project.0.join("target/kagari-declarations").exists());
    fs::remove_file(project.0.join("output.kgr")).unwrap();
    let artifact = project.run(&["run-artifact", "output.kbc"]);
    assert!(artifact.status.success(), "{artifact:?}");
    assert_eq!(artifact.stdout, output.stdout);
}

#[test]
fn std_tasks_from_cli_artifact_run_in_a_host_scope() {
    let project = Project::new();
    project.write("tasks.kgr", include_str!("fixtures/std-tasks.kgr"));

    let output = project.run(&["run", "tasks.kgr"]);
    assert!(output.status.success(), "{output:?}");
    let emitted = project.run(&["emit", "tasks.kgr", "-o", "tasks.kbc"]);
    assert!(emitted.status.success(), "{emitted:?}");
    fs::remove_file(project.0.join("tasks.kgr")).unwrap();
    let artifact = BytecodeArtifact::from_bytes(&fs::read(project.0.join("tasks.kbc")).unwrap())
        .expect("decode the artifact emitted by kg");
    assert!(artifact.records().source.is_none());
    let program = Program::from_artifact(artifact, &Default::default(), &Default::default())
        .expect("prepare the source-free program");

    // CLI emits an artifact against the standard installation that includes std::io.
    // The artifact cannot authorize a missing provider, even without a call to it.
    let mut missing = portable::installation(None, &Default::default())
        .unwrap()
        .runtime(Default::default());
    let rejected = missing
        .load_program(&program, LoadOptions::default())
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("native declaration is not installed"),
        "{rejected}"
    );
    let output = Arc::new(std::sync::Mutex::new(String::new()));
    let seen = output.clone();
    let bindings = io::bindings(move |cx, value, suffix| {
        cx.read_string(value, |text| {
            let mut output = seen.lock().unwrap();
            output.push_str(text);
            output.push_str(suffix);
        })
        .map_err(|error| HostError::new(error.to_string()))
    });
    let installation = portable::installation(Some(bindings), &Default::default()).unwrap();
    let mut runtime = installation.runtime(Default::default());
    let installed = runtime
        .load_program(&program, LoadOptions::default())
        .unwrap();
    let owner = runtime.select_program(&installed).unwrap();
    let scope = runtime
        .create_dispatched_task_scope(&owner, Default::default(), Arc::new(|_| Ok(())))
        .unwrap();
    let budget = NonZeroUsize::new(1024).unwrap();

    for cancel in [false, true] {
        let submit = runtime
            .start(
                &owner,
                "submit",
                &[scope.capability().clone(), RootedValue::from(cancel)],
                Default::default(),
            )
            .unwrap();
        let DriveResult::Complete(admitted) = runtime.drive(&submit, budget).unwrap() else {
            panic!("the synchronous submission did not finish");
        };
        assert!(admitted.unwrap().as_bool().unwrap());
        let [task] = runtime.ready_tasks(&scope).unwrap().try_into().unwrap();
        assert!(runtime.take_task_report(&scope, task).unwrap().is_none());
        for _ in 0..16 {
            match runtime.drive_task(&scope, task, budget).unwrap() {
                TaskDriveResult::Complete => break,
                TaskDriveResult::Runnable => {}
                TaskDriveResult::Waiting => {
                    // `join` runs its internal branches on the Runtime scheduler.
                    assert!(
                        runtime
                            .poll(&mut Context::from_waker(Waker::noop()))
                            .is_pending()
                    );
                }
                state => panic!("unexpected task state: {state:?}"),
            }
        }

        let report = runtime
            .take_task_report(&scope, task)
            .unwrap()
            .expect("task must finish within the bounded drive loop");
        assert_eq!(report.task, task);
        if cancel {
            let failure = report.outcome.unwrap_err();
            assert_eq!(failure.error.kind(), RuntimeErrorKind::Cancelled);
            assert_eq!(failure.cancellation, Some(CancellationCause::Explicit));
        } else {
            assert_eq!(report.outcome.unwrap().as_i32().unwrap(), 42);
        }
        assert_eq!(
            runtime.drive_task(&scope, task, budget).unwrap(),
            TaskDriveResult::Stale
        );
    }
    assert!(output.lock().unwrap().is_empty());
}

#[test]
fn lint_cli_policy_required_errors_and_rule_help() {
    let project = Project::new();
    // Help needs neither a manifest nor provider/declaration-cache preparation.
    let list = project.run(&["lint", "--list-rules"]);
    assert!(list.status.success());
    assert_eq!(String::from_utf8(list.stdout).unwrap().lines().count(), 6);
    let explain = project.run(&["lint", "--explain", "unused_binding"]);
    assert!(explain.status.success());
    assert!(
        String::from_utf8(explain.stdout)
            .unwrap()
            .contains("effects")
    );
    assert!(!project.0.join("target").exists());
    assert_eq!(
        project.run(&["lint", "--explain", "missing"]).status.code(),
        Some(2)
    );
    assert_eq!(
        project
            .run(&["check", "-A", "unused_binding"])
            .status
            .code(),
        Some(2)
    );
    project.write(
        "script.kgr",
        include_str!("fixtures/ui/lint/unused-binding.kgr"),
    );
    assert!(
        project
            .run(&[
                "lint",
                "script.kgr",
                "-A",
                "unused_binding",
                "-D",
                "warnings"
            ])
            .status
            .success()
    );
}

#[test]
fn lint_identity_overflow_is_reported_as_a_source_error() {
    let project = Project::new();
    let child = "x".repeat(MAX_IDENTITY_PATH_BYTES + 1);
    project.write(
        "script.kgr",
        &format!(r#"#[tool::allow("unused_parameter")] mod {child};"#),
    );
    let output = project.run(&["lint", "script.kgr", "--message-format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let diagnostics = records(&output);
    assert!(diagnostics.iter().any(|record| {
        record["code"] == "KG_SOURCE_INPUT"
            && record["message"]
                .as_str()
                .unwrap()
                .contains("module identity path byte length limit exceeded")
    }));
    assert!(
        !diagnostics
            .iter()
            .any(|record| record["code"] == "KG_ANALYSIS_CANCELLED")
    );
}

#[test]
fn lint_project_scope_and_configuration_precedence() {
    let project = Project::new();
    project.write(
        "Kagari.toml",
        "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\ndep={path='dep'}",
    );
    project.write(
        "src/lib.kgr",
        r#"#[tool::warn("unused_parameter")] fn good(value:i32){val unused=dep::answer();}"#,
    );
    project.write("dep/Kagari.toml", "[package]\nname='dep'\nversion='1.0.0'");
    project.write("dep/src/lib.kgr", "pub fn answer()->i32{val not_used=1;42}");
    project.write(
        "Kagari.tools.toml",
        "[lint]\nunused_parameter='allow'\nunused_binding='allow'",
    );
    let output = project.run(&["lint", "--message-format", "json"]);
    assert!(output.status.success(), "{output:?}");
    let json = records(&output);
    assert_eq!(json.len(), 2, "{json:?}");
    assert_eq!(json[0]["code"], "unused_parameter");
    assert!(project.0.join("Kagari.lock").is_file());
    let override_level =
        project.run(&["lint", "-D", "unused_parameter", "--message-format", "json"]);
    assert_eq!(override_level.status.code(), Some(1));
    assert_eq!(records(&override_level)[0]["severity"], "error");
    // Required dependency errors remain visible even when every optional rule is allowed.
    project.write("dep/src/lib.kgr", "pub fn answer()->i32{true}");
    assert_eq!(
        project
            .run(&["lint", "-A", "unused_parameter"])
            .status
            .code(),
        Some(1)
    );
    project.write("Kagari.tools.toml", "[lint]\nunknown='allow'");
    assert_eq!(project.run(&["lint"]).status.code(), Some(2));
}

#[test]
fn workspace_tools_preserve_semantics_and_agree_with_direct_sdk_checking() {
    let project = Project::new();
    project.write(
        "Kagari.toml",
        "[workspace]\nmembers=['app','broken']\ndefault-members=['app']",
    );
    project.write("app/Kagari.toml", "[package]\nname='app'\nversion='1.0.0'");
    project.write(
        "broken/Kagari.toml",
        "[package]\nname='broken'\nversion='1.0.0'",
    );
    project.write(
        "Kagari.tools.toml",
        "[format]\nindent_width=2\nmax_width=60\n[lint]\nunused_binding='warn'",
    );
    let original = "mod child; fn main()->i32{val data=[0];val change=||{data[0]+=1;data[0]};val value=child::value();val _text=\"蟺 {value}\";change()+change()+child::value()}";
    project.write("app/src/lib.kgr", original);
    project.write(
        "app/src/child.kgr",
        "pub fn value()->i32{40}// keep this comment\n",
    );
    project.write(
        "broken/src/lib.kgr",
        "fn broken()->i32{true} fn healthy(){val unused=1;}",
    );
    let input = FilesystemSources::new(&project.0).unwrap();
    let options = ProjectOptions {
        selection: MemberSelection::Workspace,
        ..Default::default()
    };
    let before = ProjectInputs::load(&input, "", &options, &Default::default()).unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_library(None, &Default::default())
        .unwrap();
    let engine = builder.build().unwrap();
    assert_eq!(execute(&engine, &before.programs()["app"]), 43);
    assert_eq!(
        project
            .run(&["fmt", "--workspace", "--check"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        fs::read_to_string(project.0.join("app/src/lib.kgr")).unwrap(),
        original
    );
    assert!(project.run(&["fmt", "--workspace"]).status.success());
    assert!(!project.0.join("Kagari.lock").exists());
    assert!(
        project
            .run(&["fmt", "--workspace", "--check"])
            .status
            .success()
    );
    let formatted = fs::read(project.0.join("app/src/lib.kgr")).unwrap();
    assert!(project.run(&["fmt", "--workspace"]).status.success());
    assert_eq!(
        fs::read(project.0.join("app/src/lib.kgr")).unwrap(),
        formatted
    );
    let after = ProjectInputs::load(&input, "", &options, &Default::default()).unwrap();
    assert_eq!(execute(&engine, &after.programs()["app"]), 43);
    let cli = project.run(&["check", "--workspace", "--message-format", "json"]);
    assert_eq!(cli.status.code(), Some(1));
    let json = records(&cli);
    assert_eq!(json.last().unwrap()["succeeded"], 1);
    assert_eq!(json.last().unwrap()["failed"], 1);
    assert_eq!(json.last().unwrap()["incomplete"], 0);
    for (member, inputs) in after.programs() {
        let result = engine.compile_package(inputs, &Default::default());
        let errors: Vec<_> = json
            .iter()
            .filter(|record| record["context"] == *member && record["severity"] == "error")
            .collect();
        assert_eq!(result.is_ok(), errors.is_empty());
        if let Err(EmbeddingError::Diagnostics { diagnostics }) = result {
            for diagnostic in diagnostics {
                assert!(
                    errors
                        .iter()
                        .any(|record| record["code"] == diagnostic.code)
                );
            }
        }
    }
    let lint = project.run(&["lint", "--workspace", "--message-format", "json"]);
    assert_eq!(lint.status.code(), Some(1));
    assert!(
        records(&lint)
            .iter()
            .any(|record| record["code"] == "unused_binding" && record["context"] == "broken")
    );
    assert!(!project.0.join("target/kagari/programs").exists());
}

fn execute(engine: &KagariEngine, inputs: &ProgramInputs) -> i32 {
    let checked = engine.compile_package(inputs, &Default::default()).unwrap();
    let artifact = engine
        .emit_artifact(&checked, ArtifactOptions::default())
        .unwrap();
    let context = ExecutionContext::default();
    let program = Program::from_artifact(
        artifact,
        &ArtifactCompatibility::default(),
        &context.cancellation,
    )
    .unwrap();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime
        .load_program(&program, LoadOptions::default())
        .unwrap();
    runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap()
        .return_value
        .as_i32()
        .unwrap()
}
