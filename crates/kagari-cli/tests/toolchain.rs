//! Actual command/output contracts; semantic rule cases live in kagari-lint.

use kagari::engine::source::{SourceSession, prepare, standard};
use kagari_base::{cancellation::CancellationToken, identity::MAX_IDENTITY_PATH_BYTES};
use kagari_bytecode::artifact::{ArtifactKind, CompactArtifact};
use kagari_package::{
    filesystem::FilesystemSources,
    project::{ProjectInputs, ProjectOptions},
    snapshot::ProgramInputs,
    workspace::MemberSelection,
};
use kagari_runtime::{
    compact::{DriveStatus, Engine, LinkError, NativeLinkFault, TaskScopeRoot},
    error::RuntimeErrorKind,
};
use kagari_stdlib::{io, portable};
use std::{collections::BTreeMap, fs, path::Path};

mod support;
mod ui;

use support::Project;
use ui::wire;

#[test]
fn modular_project_runs_with_explicit_packages_or_a_copied_application() {
    let source = Project::new();
    let graph = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kagari/tests/fixtures/sdk/graph");
    let copy = |path: &str| source.write(path, &fs::read_to_string(graph.join(path)).unwrap());
    copy("Kagari.toml");
    source.write("src/lib.kgr", include_str!("fixtures/diamond-entry.kgr"));
    for name in ["combat", "loot", "rules"] {
        copy(&format!("{name}/Kagari.toml"));
        copy(&format!("{name}/src/lib.kgr"));
    }
    let built = source.run(&["build", "-o", "server.kbc"]);
    assert!(built.status.success(), "{built:?}");
    let report = String::from_utf8(built.stdout).unwrap();
    let mut lines = report.lines();
    let root = lines
        .next()
        .unwrap()
        .strip_prefix("built server: ")
        .unwrap();
    assert_eq!(
        Path::new(root).canonicalize().unwrap(),
        source.0.join("server.kbc")
    );
    let dependencies: Vec<_> = lines
        .map(|line| {
            line.strip_prefix("  dependency ")
                .unwrap()
                .split_once(": ")
                .unwrap()
        })
        .collect();
    assert_eq!(report.lines().count(), 4);

    let json_args = [
        "build",
        "-o",
        "server.kbc",
        "--quiet",
        "--color",
        "always",
        "--message-format",
        "json",
    ];
    let built = source.run(&json_args);
    assert!(built.status.success(), "{built:?}");
    let json = wire::report(&built, "build", [1, 0, 0]);
    let [server] = json.artifacts.as_slice() else {
        panic!("{json:?}")
    };
    let physical = |path: &str| source.0.join(path).canonicalize().unwrap();
    assert_eq!(server.context, "server");
    assert_eq!(server.kind, "kbc");
    assert_eq!(physical(&server.path), physical(root));
    assert!(
        server
            .dependencies
            .iter()
            .map(|path| physical(path))
            .eq(dependencies.iter().map(|(_, path)| physical(path))),
        "{server:?}"
    );

    let dependencies: BTreeMap<_, _> = dependencies.into_iter().collect();
    assert_eq!(
        dependencies.keys().copied().collect::<Vec<_>>(),
        ["combat", "loot", "rules"]
    );
    let mut args = vec![
        "inspect",
        root,
        "--dep",
        dependencies["loot"],
        "--dep",
        dependencies["combat"],
    ];
    let missing = source.run(&args);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(
        missing.stdout.is_empty(),
        "missing dependency must prevent disassembly"
    );
    let diagnostic = String::from_utf8_lossy(&missing.stderr);
    assert!(
        diagnostic.contains("artifact dependency") && diagnostic.contains("--dep PATH"),
        "{missing:?}"
    );
    args.extend(["--dep", dependencies["rules"], "--list-functions"]);
    let inspection = source.run(&args);
    assert!(inspection.status.success(), "{inspection:?}");
    let listing = String::from_utf8(inspection.stdout).unwrap();
    assert!(listing.contains("delivery: Package"), "{listing}");
    assert_eq!(listing.matches("dependency: ").count(), 3, "{listing}");
    assert!(
        listing.contains("main") && listing.contains("bonus"),
        "{listing}"
    );
    args[0] = "run";
    args.pop();
    let run = source.run(&args);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"score=42\n");

    let app = source.run(&["build", "--app", "-o", "server.kapp"]);
    assert!(app.status.success(), "{app:?}");
    assert_eq!(String::from_utf8(app.stdout).unwrap().lines().count(), 1);
    let clean = Project::new();
    fs::copy(source.0.join("server.kapp"), clean.0.join("server.kapp")).unwrap();
    let package = fs::read(root).unwrap();
    source.write(
        "src/lib.kgr",
        include_str!("fixtures/ui/lint/required-error.kgr"),
    );
    let failed = source.run(&json_args);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let json = wire::report(&failed, "build", [0, 1, 0]);
    assert!(
        json.diagnostics
            .iter()
            .any(|d| d.context == "server" && d.code == "E0229")
    );
    assert!(json.artifacts.is_empty(), "{json:?}");
    assert!(
        fs::read(root).unwrap() == package,
        "failed build replaced the previous package"
    );
    drop(source);
    let app = clean.run(&["run", "server.kapp"]);
    assert!(app.status.success(), "{app:?}");
    assert_eq!(app.stdout, run.stdout);
    let inspection = clean.run(&["inspect", "server.kapp", "--list-functions"]);
    assert!(inspection.status.success(), "{inspection:?}");
    let listing = String::from_utf8(inspection.stdout).unwrap();
    assert!(listing.contains("delivery: Application"), "{listing}");
    assert!(!listing.contains("dependency: "), "{listing}");
    assert!(
        listing.contains("main") && listing.contains("bonus"),
        "{listing}"
    );
    let bytes = fs::read(clean.0.join("server.kapp")).unwrap();
    assert_eq!(
        ArtifactKind::detect(&bytes).unwrap(),
        ArtifactKind::Application
    );
    fs::write(clean.0.join("renamed.kapp"), package).unwrap();
    fs::write(clean.0.join("renamed.kbc"), bytes).unwrap();
    for args in [["run", "renamed.kapp"], ["inspect", "renamed.kbc"]] {
        let error = clean.run(&args);
        assert_eq!(error.status.code(), Some(1), "{error:?}");
        assert!(error.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&error.stderr).contains("header and suffix disagree"),
            "{error:?}"
        );
    }
    let error = clean.run(&["run", "server.kapp", "--dep", "absent.kbc"]);
    assert_eq!(error.status.code(), Some(2), "{error:?}");
    assert!(error.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&error.stderr).contains("cannot supplement"),
        "{error:?}"
    );
}

#[test]
fn project_build_freezes_the_script_overflow_policy() {
    let project = Project::new();
    project.write(
        "Kagari.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\n",
    );
    project.write("src/lib.kgr", include_str!("fixtures/tail-trap.kgr"));
    let run = project.run(&["run", "--overflow-checks", "off"]);
    assert!(run.status.success(), "{run:?}");

    let build = |args: &[&str]| {
        let output = project.run(args);
        assert!(output.status.success(), "{output:?}");
        let report = String::from_utf8(output.stdout).unwrap();
        report
            .trim_end()
            .strip_prefix("built app: ")
            .unwrap()
            .to_owned()
    };
    let checked = build(&["build"]);
    let wrapping = build(&["build", "--release"]);
    let release_first = build(&[
        "build",
        "--release",
        "--overflow-checks",
        "on",
        "-o",
        "first.kbc",
    ]);
    let release_last = build(&[
        "build",
        "--overflow-checks",
        "on",
        "--release",
        "-o",
        "last.kbc",
    ]);
    fs::remove_file(project.0.join("src/lib.kgr")).unwrap();

    for artifact in [checked, release_first, release_last] {
        assert_ne!(artifact, wrapping);
        let trap = project.run(&["run", &artifact]);
        assert_eq!(trap.status.code(), Some(1), "{trap:?}");
        let message = String::from_utf8_lossy(&trap.stderr);
        assert!(
            message.starts_with("KG_RUNTIME_SCRIPT_TRAP: integer overflow"),
            "{trap:?}"
        );
        assert!(!message.contains("kg explain"), "{message}");
    }
    let run = project.run(&["run", &wrapping]);
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn kgc_emits_one_explicit_module_tree_without_workspace_discovery() {
    let project = Project::new();
    project.write("Kagari.toml", "[broken");
    project.write("Kagari.lock", "[broken");
    project.write("unused.kgr", "fn (");
    project.write("main.kgr", include_str!("fixtures/standalone/main.kgr"));
    project.write("bonus.kgr", include_str!("fixtures/standalone/bonus.kgr"));

    let built = project.kgc(&[
        "main.kgr",
        "--name",
        "rules",
        "--kind",
        "app",
        "--profile",
        "release",
        "--std",
        "io",
        "--emit",
        "kapp,mir,dep-info",
        "--out-dir",
        "out",
        "--message-format",
        "json",
        "--progress",
        "always",
    ]);
    assert!(built.status.success(), "{built:?}");
    let json = wire::report(&built, "build", [1, 0, 0]);
    let expected = [
        ("dep-info", "rules.d"),
        ("kapp", "rules.kapp"),
        ("mir", "rules.mir"),
    ];
    assert_eq!(json.artifacts.len(), expected.len(), "{json:?}");
    for (artifact, (kind, file)) in json.artifacts.iter().zip(expected) {
        assert_eq!(artifact.context, "rules");
        assert_eq!(artifact.kind, kind);
        assert!(artifact.dependencies.is_empty(), "{artifact:?}");
        assert_eq!(
            project.0.join(&artifact.path).canonicalize().unwrap(),
            project.0.join("out").join(file)
        );
    }
    let mir = fs::read_to_string(project.0.join("out/rules.mir")).unwrap();
    assert!(mir.contains("overflow=Wrapping"));
    assert!(
        mir.lines()
            .any(|line| line.starts_with("fn ") && line.contains("main"))
    );
    let dep_info = fs::read_to_string(project.0.join("out/rules.d")).unwrap();
    let (targets, inputs) = dep_info.split_once(": ").unwrap();
    assert!(
        targets.contains("rules.kapp") && targets.contains("rules.mir"),
        "{targets}"
    );
    for expected in ["main.kgr", "bonus.kgr"] {
        assert!(inputs.contains(expected), "{inputs}");
    }
    for excluded in ["unused.kgr", "Kagari.toml", "Kagari.lock"] {
        assert!(!inputs.contains(excluded), "{inputs}");
    }

    let cancel = CancellationToken::default();
    let load = |file: &str| {
        CompactArtifact::from_bytes(&fs::read(project.0.join(file)).unwrap(), &cancel).unwrap()
    };
    let original = load("out/rules.kapp");
    assert!(original.source_package().is_some());
    let stripped = project.kgc(&[
        "main.kgr",
        "--name",
        "rules",
        "--kind",
        "app",
        "--std",
        "io",
        "--release",
        "--strip-debug",
        "-o",
        "stripped.kapp",
    ]);
    assert!(stripped.status.success(), "{stripped:?}");
    let stripped = load("stripped.kapp");
    assert!(stripped.source_package().is_none());
    assert_eq!(
        stripped.executable_fingerprint(),
        original.executable_fingerprint()
    );

    let missing = project.kgc(&[
        "main.kgr",
        "--release",
        "--std",
        "none",
        "--message-format",
        "short",
    ]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("std::io::println"),
        "{missing:?}"
    );
    assert!(!project.0.join("main.kbc").exists());

    for source in ["main.kgr", "bonus.kgr"] {
        fs::remove_file(project.0.join(source)).unwrap();
    }
    let output = project.run(&["run", "out/rules.kapp"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"score=-2147483648\n");
}

#[test]
fn kgc_rejects_conflicting_outputs_before_writing() {
    let project = Project::new();
    project.write("main.kgr", include_str!("fixtures/scalar-main.kgr"));
    project.write("chosen.kbc", "original");
    for (args, expected) in [
        (["main.kgr", "--emit", "kbc,mir", "-o", "chosen.kbc"], "-o"),
        (
            ["main.kgr", "--out-dir", "out", "-o", "chosen.kbc"],
            "--out-dir",
        ),
        (["main.kgr", "--kind", "app", "--emit", "kbc"], "--kind"),
    ] {
        let rejected = project.kgc(&args);
        assert_eq!(rejected.status.code(), Some(2), "{args:?}: {rejected:?}");
        assert!(rejected.stdout.is_empty(), "{rejected:?}");
        assert!(
            String::from_utf8_lossy(&rejected.stderr).contains(expected),
            "{rejected:?}"
        );
    }
    assert_eq!(fs::read(project.0.join("chosen.kbc")).unwrap(), b"original");
    for path in ["out", "main.kbc", "main.kapp", "main.mir"] {
        assert!(!project.0.join(path).exists(), "{path}");
    }
}

#[test]
fn std_io_writes_exact_stdout_from_source_and_artifact() {
    let project = Project::new();
    project.write("single/output.kgr", include_str!("fixtures/std-io.kgr"));

    let output = project.run(&["run", "single/output.kgr", "--progress", "always"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        output.stdout,
        "hello 😀 from std::io\ndone -42 true '\\n' \"🦀\\n\"".as_bytes()
    );

    let rejected = project.run(&["run", "single/output.kgr", "--message-format", "json"]);
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert!(rejected.stdout.is_empty(), "{rejected:?}");

    // A valid source may still fail at the final file replacement.
    fs::create_dir(project.0.join("blocked.kbc")).unwrap();
    let failed = project.run(&[
        "build",
        "single/output.kgr",
        "-o",
        "blocked.kbc",
        "--message-format",
        "json",
    ]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let json = wire::report(&failed, "build", [0, 1, 0]);
    assert!(json.artifacts.is_empty(), "{json:?}");
    assert!(
        json.diagnostics
            .iter()
            .any(|d| d.severity == "error" && d.message.contains("blocked.kbc")),
        "{json:?}"
    );
    assert!(project.0.join("blocked.kbc").is_dir());

    let built = project.run(&["build", "single/output.kgr"]);
    assert!(built.status.success(), "{built:?}");
    let standalone = project.kgc(&[
        "single/output.kgr",
        "--single-file",
        "--profile",
        "dev",
        "-o",
        "standalone.kbc",
    ]);
    assert!(standalone.status.success(), "{standalone:?}");
    assert!(!project.0.join("target/kagari-declarations").exists());
    fs::remove_file(project.0.join("single/output.kgr")).unwrap();
    let artifact = project.run(&["run", "single/output.kbc"]);
    assert!(artifact.status.success(), "{artifact:?}");
    assert_eq!(artifact.stdout, output.stdout);

    let cancel = CancellationToken::default();
    let bytes = fs::read(project.0.join("single/output.kbc")).unwrap();
    assert!(
        bytes == fs::read(project.0.join("standalone.kbc")).unwrap(),
        "kg build and kgc --single-file produced different packages"
    );
    let decoded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(decoded.source_package().is_none());
    let (verified, _) = decoded.into_parts();
    let missing = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    assert!(matches!(
        missing.link(verified, &cancel),
        Err(LinkError::NativeImport {
            source: NativeLinkFault::Missing,
            ..
        })
    ));

    let rejected = project.run(&["run", "--jit", "single/output.kbc"]);
    assert!(rejected.stdout.is_empty(), "artifact must not execute");
    let diagnostic = String::from_utf8(rejected.stderr).unwrap();
    if cfg!(feature = "jit") {
        assert_eq!(rejected.status.code(), Some(1));
        assert!(
            diagnostic.contains("native preparation failed"),
            "{diagnostic}"
        );
    } else {
        assert_eq!(rejected.status.code(), Some(2));
        assert!(
            diagnostic.contains("without the `jit` feature"),
            "{diagnostic}"
        );
    }

    let inspection = project.run(&["inspect", "single/output.kbc", "--list-functions"]);
    assert!(inspection.status.success(), "{inspection:?}");
    let listing = String::from_utf8(inspection.stdout).unwrap();
    assert!(listing.starts_with("artifact: "), "{listing}");
    let header = listing
        .lines()
        .find(|line| line.starts_with("fn @") && line.contains("main"))
        .expect("directory lists the main function");
    assert!(!listing.contains("hello 😀 from std::io"));
    let selector = header.split_whitespace().nth(1).unwrap();
    let inspection = project.run(&["inspect", "single/output.kbc", "--function", selector]);
    assert!(inspection.status.success(), "{inspection:?}");
    let selected = String::from_utf8(inspection.stdout).unwrap();
    assert_eq!(
        selected
            .lines()
            .filter(|line| line.starts_with("fn @"))
            .collect::<Vec<_>>(),
        [header],
    );
    assert!(selected.contains("origin @"), "{selected}");

    let inspection = project.run(&["inspect", "single/output.kbc"]);
    assert!(inspection.status.success(), "{inspection:?}");
    let full = String::from_utf8(inspection.stdout).unwrap();
    assert!(full.contains(header) && full.contains("origin @"), "{full}");
    let invalid = project.run(&["inspect", "single/output.kbc", "--function", "@999999"]);
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert!(
        invalid.stdout.is_empty(),
        "selection must precede normal output"
    );
}

#[cfg(feature = "jit")]
#[test]
fn source_and_artifact_accept_explicit_jit() {
    let project = Project::new();
    project.write("scalar.kgr", include_str!("fixtures/scalar-main.kgr"));
    let output = project.run(&["run", "--jit", "scalar.kgr"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let built = project.run(&["build", "scalar.kgr"]);
    assert!(built.status.success(), "{built:?}");
    fs::remove_file(project.0.join("scalar.kgr")).unwrap();
    let output = project.run(&["run", "--jit", "scalar.kbc"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");

    let overflow = include_str!("fixtures/scalar-overflow.kgr");
    project.write("overflow.kgr", overflow);
    let built = project.run(&["build", "overflow.kgr"]);
    assert!(built.status.success(), "{built:?}");
    fs::remove_file(project.0.join("overflow.kgr")).unwrap();
    let interpreted = project.run(&["run", "overflow.kbc"]);
    let compiled = project.run(&["run", "--jit", "overflow.kbc"]);
    for output in [&interpreted, &compiled] {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }
    assert_eq!(compiled.stderr, interpreted.stderr);
    let message = String::from_utf8(compiled.stderr).unwrap();
    let expression = "2147483647 + 1";
    let start = overflow.find(expression).unwrap();
    assert!(
        message.starts_with("KG_RUNTIME_SCRIPT_TRAP: integer overflow\n"),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "overflow.kgr at bytes {start}..{}",
            start + expression.len()
        )),
        "{message}"
    );
}

#[test]
fn std_tasks_from_cli_artifact_run_in_a_host_scope() {
    let project = Project::new();
    project.write("tasks.kgr", include_str!("fixtures/std-tasks.kgr"));

    let output = project.run(&["run", "tasks.kgr"]);
    assert!(output.status.success(), "{output:?}");
    let built = project.run(&["build", "tasks.kgr", "-o", "standalone.kbc"]);
    assert!(built.status.success(), "{built:?}");
    assert!(!project.0.join("tasks.kbc").exists());
    fs::remove_file(project.0.join("tasks.kgr")).unwrap();
    let cancel = CancellationToken::default();
    let decoded = CompactArtifact::from_bytes(
        &fs::read(project.0.join("standalone.kbc")).unwrap(),
        &cancel,
    )
    .expect("decode the artifact built by kg");
    assert!(decoded.source_package().is_none());
    let (verified, _) = decoded.into_parts();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let submit = program
        .bind_async::<(TaskScopeRoot, bool), i32>("submit")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();

    let success = actor
        .submit_with_cancel(submit, (&handle, false), &cancel)
        .unwrap();
    let stopped = actor
        .submit_with_cancel(submit, (&handle, true), &cancel)
        .unwrap();
    assert!(success.outcome().is_none());
    assert!(stopped.outcome().is_none());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(success.outcome().unwrap().result().unwrap(), 42);
    let stopped = stopped.outcome().unwrap();
    let failure = stopped.result().unwrap_err();
    assert_eq!(failure.kind(), RuntimeErrorKind::Cancelled);
    assert_eq!(
        failure.to_string(),
        "Task dependency terminated: compact execution cancelled"
    );
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    scope.close(&mut actor).unwrap();
}

#[test]
fn help_is_discoverable_and_does_not_require_a_target() {
    let project = Project::new();
    let help = |args: &[&str]| {
        let output = project.run(args);
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let top = help(&["--help"]);
    assert_eq!(help(&["-h"]), top);
    assert_eq!(help(&["help"]), top);
    for heading in ["Core:", "Code Quality:", "Inspection:"] {
        assert!(top.contains(heading), "{top}");
    }
    assert!(top.contains("explain"), "{top}");
    for command in ["run", "build", "check", "fmt", "lint", "explain", "inspect"] {
        let command_help = help(&["help", command]);
        assert_eq!(help(&[command, "--help"]), command_help);
        assert_eq!(help(&[command, "-h"]), command_help);
        assert!(
            command_help.contains(&format!("kg {command} ")),
            "{command_help}"
        );
        match command {
            "build" => assert!(command_help.contains("--app"), "{command_help}"),
            "explain" => assert!(
                command_help.contains("argument-type-mismatch"),
                "{command_help}"
            ),
            "run" | "inspect" => assert!(command_help.contains("--dep"), "{command_help}"),
            _ => {}
        }
    }
    let missing = project.run(&[]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
    assert_eq!(
        String::from_utf8(missing.stderr).unwrap().trim_end(),
        top.trim_end()
    );
}

#[test]
fn retired_commands_and_bare_paths_are_unknown_subcommands() {
    let project = Project::new();
    project.write("sample.kgr", include_str!("fixtures/std-io.kgr"));
    for command in [
        "sample.kgr",
        "sample.kbc",
        "emit",
        "run-artifact",
        "build-aot",
        "run-aot",
        "parse",
        "disasm",
    ] {
        let output = project.run(&[command]);
        assert_eq!(output.status.code(), Some(2), "{command}: {output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains(&format!("unknown subcommand `{command}`")),
            "{error}"
        );
        assert!(error.contains("kg run <FILE>"), "{error}");
    }
}

#[test]
fn run_requires_a_file_unless_explicitly_loading_aot() {
    let project = Project::new();
    fs::create_dir(project.0.join("bundle")).unwrap();
    fs::create_dir(project.0.join("bundle.kbc")).unwrap();
    project.write("script.txt", include_str!("fixtures/std-io.kgr"));
    for target in ["bundle", "bundle.kbc", "script.txt"] {
        let output = project.run(&["run", target]);
        assert_eq!(output.status.code(), Some(2), "{target}: {output:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("kg run --aot <BUNDLE_DIR>"), "{error}");
    }
    let output = project.run(&["run", "--aot", "script.txt"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("expects a trusted native bundle directory")
    );
}

#[test]
fn syntax_only_reports_parse_errors_without_semantic_checking() {
    let project = Project::new();
    project.write(
        "ill-typed.kgr",
        include_str!("fixtures/ui/lint/required-error.kgr"),
    );
    project.write("malformed.kgr", "fn (");

    let syntax = project.run(&[
        "check",
        "--syntax-only",
        "ill-typed.kgr",
        "--message-format",
        "json",
    ]);
    assert_eq!(syntax.status.code(), Some(0), "{syntax:?}");
    assert!(
        wire::report(&syntax, "check", [1, 0, 0])
            .diagnostics
            .is_empty()
    );

    let semantic = project.run(&[
        "check",
        "ill-typed.kgr",
        "--message-format",
        "json",
        "--color",
        "always",
        "--progress",
        "always",
    ]);
    assert_eq!(semantic.status.code(), Some(1), "{semantic:?}");
    let json = wire::report(&semantic, "check", [0, 1, 0]);
    assert_eq!(json.diagnostics[0].code, "E0229");
    assert_eq!(
        json.diagnostics[0].slug.as_deref(),
        Some("return-type-mismatch")
    );

    let build = project.run(&[
        "build",
        "ill-typed.kgr",
        "--color",
        "never",
        "--progress",
        "always",
    ]);
    assert_eq!(build.status.code(), Some(1), "{build:?}");
    assert!(build.stdout.is_empty(), "{build:?}");
    let message = String::from_utf8(build.stderr).unwrap();
    assert!(!message.contains(['\r', '\x1b']), "{message:?}");
    assert_eq!(
        message
            .matches("error[E0229]: return type mismatch")
            .count(),
        1,
        "{message}"
    );
    assert_eq!(message.matches("expected `i32`, found `bool`").count(), 1);
    assert!(
        message.contains("--- return type `i32` established here"),
        "{message}"
    );
    assert!(
        message.ends_with("For more information, try `kg explain E0229`.\n"),
        "{message}"
    );

    let short = project.run(&[
        "run",
        "ill-typed.kgr",
        "--message-format",
        "short",
        "--color",
        "never",
    ]);
    assert_eq!(short.status.code(), Some(1));
    assert!(short.stdout.is_empty());
    let line = String::from_utf8(short.stderr).unwrap();
    assert_eq!(line.lines().count(), 1, "{line}");
    for output in [
        project.run(&["build", "ill-typed.kgr", "--message-format", "short"]),
        project.kgc(&[
            "ill-typed.kgr",
            "--single-file",
            "--message-format",
            "short",
        ]),
    ] {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), line);
    }
    assert!(line.ends_with("ill-typed.kgr:1:18: error[E0229]: return type mismatch in function `broken`: expected `i32`, found `bool`\n"), "{line}");

    let colored = project.run(&[
        "check",
        "ill-typed.kgr",
        "--color",
        "always",
        "--progress",
        "always",
    ]);
    assert_eq!(colored.status.code(), Some(1));
    assert!(colored.stdout.is_empty());
    let colored = String::from_utf8(colored.stderr).unwrap();
    assert!(colored.contains("\x1b[31m^^^^\x1b[0m"), "{colored}");
    assert!(!colored.contains('\r') && !colored.contains("\x1b[2K"));

    let malformed = project.run(&[
        "check",
        "--syntax-only",
        "malformed.kgr",
        "--message-format",
        "json",
    ]);
    assert_eq!(malformed.status.code(), Some(1), "{malformed:?}");
    let json = wire::report(&malformed, "check", [0, 1, 0]);
    assert!(
        json.diagnostics.iter().any(|record| {
            record.code == "E0027" && record.slug.as_deref() == Some("expected-function-name")
        }),
        "{json:?}"
    );
}

#[test]
fn explain_resolves_codes_slugs_and_lints_without_a_project() {
    let project = Project::new();
    let explain = |query| {
        let output = project.run(&["explain", query]);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let compiler = explain("E0204");
    assert!(
        compiler.starts_with("E0204 (argument-type-mismatch) — "),
        "{compiler}"
    );
    assert!(compiler.contains("```"), "{compiler}");
    assert_eq!(explain("e0204"), compiler);
    assert_eq!(explain("argument-type-mismatch"), compiler);
    let lint = explain("unused_binding");
    assert!(
        lint.starts_with("unused_binding (default: Warn, stage: Semantic)"),
        "{lint}"
    );
    assert!(lint.contains("effects"), "{lint}");

    for (query, suggestion) in [
        ("argument-type-mismach", Some("argument-type-mismatch")),
        ("Argument-type-mismatch", Some("argument-type-mismatch")),
        ("Unused_binding", Some("unused_binding")),
        ("E9999", None),
    ] {
        let output = project.run(&["explain", query]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains(query), "{message}");
        if let Some(name) = suggestion {
            assert!(
                message.contains(&format!("`kg explain {name}`")),
                "{message}"
            );
        } else {
            assert!(!message.contains("kg explain"), "{message}");
        }
    }
    assert!(!project.0.join("target").exists());
}

#[test]
fn lint_cli_policy_required_errors_and_rule_help() {
    let project = Project::new();
    let list = project.run(&["lint", "--list-rules"]);
    assert!(list.status.success());
    assert_eq!(String::from_utf8(list.stdout).unwrap().lines().count(), 6);
    assert!(!project.0.join("target").exists());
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
    let allowed = project.run(&[
        "lint",
        "script.kgr",
        "-A",
        "unused_binding",
        "-D",
        "warnings",
        "--quiet",
        "--message-format",
        "json",
    ]);
    assert!(allowed.status.success());
    assert!(
        wire::report(&allowed, "lint", [1, 0, 0])
            .diagnostics
            .is_empty()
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
    let diagnostics = wire::report(&output, "lint", [0, 1, 0]).diagnostics;
    assert!(diagnostics.iter().any(|record| {
        record.code == "KG_SOURCE_INPUT"
            && record.slug.is_none()
            && record
                .message
                .contains("module identity path byte length limit exceeded")
    }));
    assert!(
        !diagnostics
            .iter()
            .any(|record| record.code == "KG_ANALYSIS_CANCELLED")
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
    let json = wire::report(&output, "lint", [1, 0, 0]);
    assert_eq!(json.diagnostics.len(), 1, "{json:?}");
    assert_eq!(json.diagnostics[0].code, "unused_parameter");
    assert!(project.0.join("Kagari.lock").is_file());
    let override_level =
        project.run(&["lint", "-D", "unused_parameter", "--message-format", "json"]);
    assert_eq!(override_level.status.code(), Some(1));
    let promoted = wire::report(&override_level, "lint", [0, 1, 0]).diagnostics;
    assert_eq!(promoted[0].severity, "error");
    assert_eq!(promoted[0].code, "unused_parameter");
    assert_eq!(promoted[0].slug, None);
    // Required dependency errors remain visible even when every optional rule is allowed.
    project.write("dep/src/lib.kgr", "pub fn answer()->i32{true}");
    let quiet = project.run(&["lint", "-A", "unused_parameter", "-q"]);
    assert_eq!(quiet.status.code(), Some(1), "{quiet:?}");
    assert!(quiet.stdout.is_empty());
    let errors = String::from_utf8(quiet.stderr).unwrap();
    assert!(errors.contains("error[E0229]"), "{errors}");
    assert!(!errors.contains("succeeded"), "{errors}");
    project.write("Kagari.tools.toml", "[lint]\nunknown='allow'");
    assert_eq!(project.run(&["lint"]).status.code(), Some(2));
}

#[test]
fn workspace_tools_preserve_semantics_and_agree_with_direct_sdk_checking() {
    let project = Project::new();
    project.write(
        "Kagari.toml",
        "[workspace]\nmembers=['admin','app']\ndefault-members=['app']",
    );
    project.write("app/Kagari.toml", "[package]\nname='app'\nversion='1.0.0'");
    project.write(
        "admin/Kagari.toml",
        "[package]\nname='admin'\nversion='1.0.0'",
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
    // Strict build acquisition cannot publish even the complete app root.
    project.write("admin/src/lib.kgr", "mod missing;");
    let build = ["build", "--workspace", "--message-format", "json"];
    let incomplete = project.run(&build);
    assert_eq!(incomplete.status.code(), Some(1), "{incomplete:?}");
    let reported = wire::report(&incomplete, "build", [0, 0, 2]);
    assert!(reported.artifacts.is_empty());
    assert!(
        reported
            .diagnostics
            .iter()
            .any(|d| d.context == "admin" && d.code == "KG_INPUT_INCOMPLETE")
    );
    assert!(!project.0.join("Kagari.lock").exists());
    assert!(!project.0.join("target/kagari/programs").exists());

    project.write(
        "admin/src/lib.kgr",
        "fn broken()->i32{true} fn healthy(){val unused=1;}",
    );
    let input = FilesystemSources::new(&project.0).unwrap();
    let options = ProjectOptions {
        selection: MemberSelection::Workspace,
        ..Default::default()
    };
    let before = ProjectInputs::load(&input, "", &options, &Default::default()).unwrap();
    let cancel = CancellationToken::default();
    let (session, engine) = standard(io::bindings(|_, _| Ok(())), None, &cancel).unwrap();
    assert_eq!(execute(&session, &engine, &before.programs()["app"]), 43);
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
    assert_eq!(execute(&session, &engine, &after.programs()["app"]), 43);
    let cli = project.run(&["check", "--workspace", "--message-format", "json"]);
    assert_eq!(cli.status.code(), Some(1));
    let json = wire::report(&cli, "check", [1, 1, 0]);
    for (member, inputs) in after.programs() {
        let result = session.compile_package(inputs, &cancel);
        let errors: Vec<_> = json
            .diagnostics
            .iter()
            .filter(|record| record.context == *member && record.severity == "error")
            .collect();
        assert_eq!(result.is_ok(), errors.is_empty());
        if let Err(error) = result {
            let report = error.diagnostics().expect("workspace source diagnostics");
            assert!(!report.records().is_empty());
            for diagnostic in report.records() {
                let span = diagnostic.span.expect("authored error location");
                let source = report.source(span).expect("retained workspace source");
                let path = source.name().replace('\\', "/");
                assert!(path.ends_with("/admin/src/lib.kgr"), "{path}");
                assert!(
                    errors.iter().any(|record| record.code == diagnostic.code
                        && record.slug.as_deref() == diagnostic.slug
                        && record
                            .location
                            .as_ref()
                            .is_some_and(|location| location.path == path
                                && location.byte_start == span.range.start
                                && location.byte_end == span.range.end)),
                    "{errors:?}"
                );
            }
        }
    }
    let lint = project.run(&["lint", "--workspace", "--message-format", "json"]);
    assert_eq!(lint.status.code(), Some(1));
    assert!(
        wire::report(&lint, "lint", [1, 1, 0])
            .diagnostics
            .iter()
            .any(|record| record.code == "unused_binding" && record.context == "admin")
    );
    assert!(!project.0.join("target/kagari/programs").exists());

    let run = project.run(&["run", "-p", "app"]);
    assert!(run.status.success(), "{run:?}");
    assert!(!project.0.join("target/kagari/programs").exists());
    let built = project.run(&["build", "-p", "app", "-o", "app.kbc", "--quiet"]);
    assert!(built.status.success(), "{built:?}");
    assert!(
        built.stdout.is_empty() && built.stderr.is_empty(),
        "{built:?}"
    );
    assert!(project.0.join("app.kbc").is_file());

    // With complete inputs, a type error in admin must not block the later app.
    let mixed = project.run(&build);
    assert_eq!(mixed.status.code(), Some(1), "{mixed:?}");
    let reported = wire::report(&mixed, "build", [1, 1, 0]);
    assert!(
        reported
            .diagnostics
            .iter()
            .any(|d| d.context == "admin" && d.code == "E0229")
    );
    let [app] = reported.artifacts.as_slice() else {
        panic!("{reported:?}")
    };
    assert_eq!(app.context, "app");
    assert_eq!(app.kind, "kbc");
    assert!(app.dependencies.is_empty());
    assert!(project.0.join(&app.path).is_file());

    fs::remove_file(project.0.join("app/src/child.kgr")).unwrap();
    let missing = project.run(&["check", "--workspace", "--message-format", "json"]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    let reported = wire::report(&missing, "check", [0, 1, 1]);
    assert!(
        reported
            .diagnostics
            .iter()
            .any(|d| d.context == "app" && d.code == "KG_INPUT_INCOMPLETE")
    );
}

fn execute(session: &SourceSession, engine: &Engine, inputs: &ProgramInputs) -> i32 {
    let cancel = CancellationToken::default();
    let checked = session.compile_package(inputs, &cancel).unwrap();
    let verified = prepare(&checked, &Default::default()).unwrap();
    let program = engine.link(verified, &cancel).unwrap();
    program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap()
        .scalar::<i32>()
        .unwrap()
}
