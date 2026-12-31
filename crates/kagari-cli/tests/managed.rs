//! Project builds publish immutable programs separately from user copies.

use crate::{support::Project, ui::wire};
use kagari_bytecode::artifact::ArtifactKind;
use std::{
    collections::BTreeMap,
    fs::{self, File, FileTimes},
    path::{Path, PathBuf},
    process::Output,
};

fn immutable(profile: &Path, path: &str, extension: &str) -> Vec<u8> {
    let bytes = fs::read(path).unwrap();
    let name = format!("{}.{extension}", blake3::hash(&bytes));
    assert_eq!(
        Path::new(path).canonicalize().unwrap(),
        profile.join("deps").join(name)
    );
    bytes
}

fn export(profile: &Path, name: &str) -> PathBuf {
    let mut exports = fs::read_dir(profile.join("roots"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join(name))
        .filter(|path| path.is_file());
    let path = exports.next().expect("missing convenience export");
    assert!(exports.next().is_none());
    assert!(path.with_file_name("current.build.json").is_file());
    path
}

fn retry_export(source: &Project, profile: &Path, args: &[&str]) -> wire::Artifact {
    let blocked = source.0.join("blocked.kbc");
    fs::create_dir(&blocked).unwrap();
    let failed = source.run(args);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let report = wire::report(&failed, "build", [0, 1, 0]);
    assert!(
        report.diagnostics.iter().any(|d| d.code == "KG_OUTPUT"
            && d.severity == "error"
            && d.message.contains("blocked.kbc")),
        "{report:?}"
    );
    let [server] = report.artifacts.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(server.context, "server");
    assert_eq!(server.kind, "kbc");
    assert_eq!(server.dependencies.len(), 3);
    let bytes = immutable(profile, &server.path, "kbc");
    for path in &server.dependencies {
        immutable(profile, path, "kbc");
    }
    assert_score(source, server, b"score=42\n");

    let copy = export(profile, "server.kbc");
    assert!(fs::read(&copy).unwrap() == bytes);
    fs::write(&copy, b"edited convenience copy").unwrap();
    assert!(fs::read(&server.path).unwrap() == bytes);
    fs::remove_dir(&blocked).unwrap();
    let retry = source.run(args);
    assert!(retry.status.success(), "{retry:?}");
    let mut retried = wire::report(&retry, "build", [1, 0, 0]);
    assert_eq!(retried.artifacts, report.artifacts);
    assert!(fs::read(&copy).unwrap() == bytes);
    assert!(fs::read(&blocked).unwrap() == bytes);
    retried.artifacts.pop().unwrap()
}

fn with_dependencies(source: &Project, command: &[&str], dependencies: &[String]) -> Output {
    let mut args = command.to_vec();
    for path in dependencies.iter().rev() {
        args.extend(["--dep", path.as_str()]);
    }
    source.run(&args)
}

fn assert_score(source: &Project, server: &wire::Artifact, expected: &[u8]) {
    let result = with_dependencies(source, &["run", &server.path], &server.dependencies);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, expected);
}

fn reject_mixed(source: &Project, root: &str, dependencies: &[String]) {
    let result = with_dependencies(source, &["run", root], dependencies);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
    let diagnostic = String::from_utf8_lossy(&result.stderr);
    let package = diagnostic.lines().next().and_then(|line| {
        line.strip_prefix("cannot load Compact artifact: [B1] artifact dependency: mismatched package source-package:")
    });
    assert!(
        package.is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            && diagnostic.contains("--dep PATH"),
        "{result:?}"
    );
}

fn build_server(source: &Project, profile: &Path) -> wire::Artifact {
    let built = source.run(&["build", "--message-format", "json"]);
    assert!(built.status.success(), "{built:?}");
    let mut report = wire::report(&built, "build", [1, 0, 0]);
    assert_eq!(report.artifacts.len(), 1, "{report:?}");
    let server = report.artifacts.pop().unwrap();
    assert_eq!(server.dependencies.len(), 3);
    immutable(profile, &server.path, "kbc");
    for path in &server.dependencies {
        immutable(profile, path, "kbc");
    }
    server
}

fn repair_generation(source: &Project, profile: &Path, server: &wire::Artifact) {
    // Damage one input at a time so a miss on one cannot hide a stale hit on another.
    let companion = &server.dependencies[0];
    let mut bytes = fs::read(companion).unwrap();
    bytes[0] ^= 1;
    fs::write(companion, bytes).unwrap();
    assert_eq!(&build_server(source, profile), server);

    fs::remove_file(&server.path).unwrap();
    assert_eq!(&build_server(source, profile), server);

    let manifest = export(profile, "server.kbc").with_file_name("current.build.json");
    let before = fs::read(&manifest).unwrap();
    fs::write(&manifest, b"{").unwrap();
    assert_eq!(&build_server(source, profile), server);
    assert!(fs::read(&manifest).unwrap() == before);
}

fn edit_dependency(source: &Project, profile: &Path, original: &wire::Artifact, rules: usize) {
    // Restore a valid baseline before changing only the dependency bytes.
    source.write("src/lib.kgr", include_str!("fixtures/diamond-entry.kgr"));
    assert_eq!(&build_server(source, profile), original);
    let path = source.0.join("combat/src/lib.kgr");
    let before = fs::metadata(&path).unwrap();
    let modified = before.modified().unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let edited = text.replacen("19 +", "20 +", 1);
    assert_ne!(edited, text);
    fs::write(&path, &edited).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();
    let after = fs::metadata(&path).unwrap();
    assert_eq!(after.len(), before.len());
    assert_eq!(after.modified().unwrap(), modified);

    let changed = build_server(source, profile);
    assert_ne!(changed.dependencies, original.dependencies);
    assert_ne!(changed.path, original.path);
    assert_eq!(build_server(source, profile), changed);
    assert_score(source, &changed, b"score=43\n");
    assert_score(source, original, b"score=42\n");
    reject_mixed(source, &original.path, &changed.dependencies);

    let built = source.run(&["build", "--app", "--message-format", "json"]);
    assert!(built.status.success(), "{built:?}");
    let report = wire::report(&built, "build", [1, 0, 0]);
    let [app] = report.artifacts.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(app.kind, "kapp");
    assert!(app.dependencies.is_empty());
    immutable(profile, &app.path, "kapp");
    assert_score(source, app, b"score=43\n");

    let clean = source.run(&["clean", "-p", "server"]);
    assert!(clean.status.success(), "{clean:?}");
    assert!(!Path::new(&changed.path).exists());
    assert!(
        changed
            .dependencies
            .iter()
            .all(|path| !Path::new(path).exists())
    );
    assert_eq!(build_server(source, profile), changed);

    // Only combat changes its call. Loot still needs the original instance
    // and the unchanged rules source must now supply both.
    let widened = edited
        .replacen("rules::bonus::<i32>", "rules::bonus::<f64>", 1)
        .replacen("bonus(1)", "bonus(1.0)", 1);
    assert_ne!(widened, edited);
    fs::write(path, widened).unwrap();
    let specialized = build_server(source, profile);
    assert_ne!(specialized.dependencies[rules], changed.dependencies[rules]);
    let inspection = with_dependencies(
        source,
        &["inspect", &specialized.path, "--list-functions"],
        &specialized.dependencies,
    );
    assert!(inspection.status.success(), "{inspection:?}");
    let listing = String::from_utf8(inspection.stdout).unwrap();
    assert_eq!(listing.matches("bonus<i32>").count(), 1, "{listing}");
    assert_eq!(listing.matches("bonus<f64>").count(), 1, "{listing}");
    assert_score(source, &specialized, b"score=43\n");
    let mut mixed = specialized.dependencies;
    mixed[rules].clone_from(&changed.dependencies[rules]);
    reject_mixed(source, &specialized.path, &mixed);
}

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
    let profile = source.0.join("target/kagari/dev");
    let json_args = [
        "build",
        "--verify-export",
        "-o",
        "blocked.kbc",
        "--quiet",
        "--color",
        "always",
        "--message-format",
        "json",
    ];
    let server = retry_export(&source, &profile, &json_args);
    repair_generation(&source, &profile, &server);
    let run = source.run(&["run"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"score=42\n");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("Fresh server v"),
        "{run:?}"
    );
    let built = source.run(&["build", "-o", "server.kbc"]);
    assert!(built.status.success(), "{built:?}");
    let report = String::from_utf8(built.stdout).unwrap();
    let mut lines = report.lines();
    let root = lines
        .next()
        .unwrap()
        .strip_prefix("built server: ")
        .unwrap();
    let package = immutable(&profile, root, "kbc");
    assert!(fs::read(source.0.join("server.kbc")).unwrap() == package);
    let dependencies: Vec<_> = lines
        .map(|line| {
            line.strip_prefix("  dependency ")
                .unwrap()
                .split_once(": ")
                .unwrap()
        })
        .collect();
    assert_eq!(report.lines().count(), 4);

    let physical = |path: &str| source.0.join(path).canonicalize().unwrap();
    assert_eq!(physical(&server.path), physical(root));
    assert!(
        server
            .dependencies
            .iter()
            .map(|path| physical(path))
            .eq(dependencies.iter().map(|(_, path)| physical(path))),
        "{server:?}"
    );

    let rules = dependencies
        .iter()
        .position(|(name, _)| *name == "rules")
        .unwrap();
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
    assert!(listing.contains("main"), "{listing}");
    assert_eq!(listing.matches("bonus<i32>").count(), 1, "{listing}");
    assert!(!listing.contains("bonus<f64>"), "{listing}");

    let app = source.run(&["build", "--app", "--verify-export", "-o", "server.kapp"]);
    assert!(app.status.success(), "{app:?}");
    let report = String::from_utf8(app.stdout).unwrap();
    assert_eq!(report.lines().count(), 1);
    let app_path = report.trim_end().strip_prefix("built server: ").unwrap();
    let bytes = immutable(&profile, app_path, "kapp");
    assert!(fs::read(source.0.join("server.kapp")).unwrap() == bytes);
    assert!(fs::read(export(&profile, "server.kapp")).unwrap() == bytes);
    assert!(fs::read(export(&profile, "server.kbc")).unwrap() == package);
    let clean = Project::new();
    fs::copy(source.0.join("server.kapp"), clean.0.join("server.kapp")).unwrap();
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
    assert!(fs::read(source.0.join("blocked.kbc")).unwrap() == package);
    assert!(
        fs::read(root).unwrap() == package,
        "failed build replaced the previous package"
    );
    edit_dependency(&source, &profile, &server, rules);
    drop(source);
    let app = clean.run(&["run", "server.kapp"]);
    assert!(app.status.success(), "{app:?}");
    assert_eq!(app.stdout, b"score=42\n");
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

fn app(script: &str) -> Project {
    let project = Project::new();
    project.write(
        "Kagari.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\n",
    );
    project.write("src/lib.kgr", script);
    project
}

fn build_app(project: &Project, target: &Project, options: &[&str]) -> String {
    let mut args = vec!["build", "--target-dir", target.0.to_str().unwrap()];
    args.extend_from_slice(options);
    let output = project.run(&args);
    assert!(output.status.success(), "{output:?}");
    let report = String::from_utf8(output.stdout).unwrap();
    let root = report.trim_end().strip_prefix("built app: ").unwrap();
    let profile = if options.contains(&"--release") {
        "release"
    } else {
        "dev"
    };
    immutable(&target.0.join("kagari").join(profile), root, "kbc");
    root.to_owned()
}

#[test]
fn release_run_and_build_share_verified_packages_across_processes() {
    let project = app(include_str!("fixtures/scalar-main.kgr"));
    let invoke = |command: &str, extra: &[&str], expected, fresh| {
        let mut args = vec![command, "--release", "--target-dir", "out"];
        args.extend_from_slice(extra);
        let output = project.run(&args);
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        let status = String::from_utf8(output.stderr).unwrap();
        assert_eq!(status.contains("Fresh app v1.0.0"), fresh, "{status}");
        assert_ne!(
            status.contains(if command == "run" {
                "Compiling app"
            } else {
                "Building app"
            }),
            fresh,
            "{status}"
        );
        if command == "run" {
            assert!(output.stdout.is_empty());
            assert!(status.contains("Running app"), "{status}");
        }
    };
    invoke("run", &[], 42, false);
    invoke("build", &[], 0, true);
    let profile = project.0.join("out/kagari/release");
    let first = export(&profile, "app.kbc");
    fs::write(&first, b"edited export").unwrap();
    invoke("run", &[], 42, true);
    assert_eq!(fs::read(&first).unwrap(), b"edited export");
    assert!(!first.with_file_name("sessions.bin").exists());
    assert!(!project.0.join("target").exists());
    project.write("src/lib.kgr", "fn main() -> i32 { 43 }");
    invoke("build", &[], 0, false);
    invoke("run", &[], 43, true);
    invoke("run", &["--no-incremental"], 43, false);
}

#[test]
fn shifted_body_rebinds_traps_and_lint_warnings_across_processes() {
    let original = include_str!("fixtures/managed-trap.kgr");
    let project = app(original);
    let sample = |script: &str, mode: &str| {
        let built = project.run(&["build", mode, "--message-format", "json"]);
        let report = wire::report(&built, "build", [1, 0, 0]);
        let [root] = report.artifacts.as_slice() else {
            panic!("{report:?}")
        };
        let bytes = immutable(&project.0.join("target/kagari/dev"), &root.path, "kbc");
        let trap = project.run(&["run", &root.path]);
        assert_eq!(trap.status.code(), Some(1), "{trap:?}");
        let message = String::from_utf8(trap.stderr).unwrap();
        let expression = "n + 1";
        let start = script.find(expression).unwrap();
        let end = start + expression.len();
        assert!(
            message.starts_with("KG_RUNTIME_SCRIPT_TRAP: integer overflow\n"),
            "{message}"
        );
        assert!(
            message.contains(&format!("lib.kgr at bytes {start}..{end})")),
            "{message}"
        );

        let lint = project.run(&["lint", "--message-format", "json"]);
        let warnings = wire::report(&lint, "lint", [1, 0, 0]);
        let [warning] = warnings.diagnostics.as_slice() else {
            panic!("{warnings:?}")
        };
        assert_eq!(warning.code, "unused_binding");
        assert_eq!(warning.severity, "warning");
        let span = warning.location.as_ref().unwrap();
        assert!(span.path.ends_with("/src/lib.kgr"));
        assert_eq!(&script[span.byte_start..span.byte_end], "unused");
        (bytes, message, warnings)
    };
    let initial = sample(original, "--incremental");
    // Shift the operator inside the otherwise unchanged body by a non-ASCII line.
    let moved = original.replace("    n + 1", "    // π\n    n + 1");
    project.write("src/lib.kgr", &moved);
    let warm = sample(&moved, "--incremental");
    assert_ne!(initial.0, warm.0);
    // Isolate both the compiler store and immutable outputs for the cold oracle.
    fs::rename(project.0.join("target"), project.0.join("previous")).unwrap();
    assert_eq!(warm, sample(&moved, "--no-incremental"));
}

#[test]
fn project_build_freezes_the_script_overflow_policy() {
    let project = app(include_str!("fixtures/tail-trap.kgr"));
    let target = Project::new();
    // The wrapped i32::MIN has zero in its low byte on Unix.
    let expected = if cfg!(windows) { i32::MIN } else { 0 };
    let run = project.run(&["run", "--overflow-checks", "off"]);
    assert_eq!(run.status.code(), Some(expected), "{run:?}");

    let build = |options: &[&str]| build_app(&project, &target, options);
    let checked = build(&["--no-incremental"]);
    let wrapping = build(&["--release", "--incremental"]);
    let release_first = build(&[
        "--release",
        "--incremental",
        "--overflow-checks",
        "on",
        "-o",
        "first.kbc",
    ]);
    let release_last = build(&["--overflow-checks", "on", "--release", "-o", "last.kbc"]);
    assert_eq!(release_first, release_last);
    fs::remove_file(project.0.join("src/lib.kgr")).unwrap();

    for artifact in [&checked, &release_first, &release_last] {
        assert_ne!(artifact, &wrapping);
        let trap = project.run(&["run", artifact]);
        assert_eq!(trap.status.code(), Some(1), "{trap:?}");
        let message = String::from_utf8_lossy(&trap.stderr);
        assert!(
            message.starts_with("KG_RUNTIME_SCRIPT_TRAP: integer overflow"),
            "{trap:?}"
        );
        assert!(!message.contains("kg explain"), "{message}");
    }
    let run = project.run(&["run", &wrapping]);
    assert_eq!(run.status.code(), Some(expected), "{run:?}");
    clean_release(&project, &target, &checked, &release_last);
}

fn clean_release(project: &Project, target: &Project, dev: &str, release: &str) {
    let profile = target.0.join("kagari/release");
    let copy = export(&profile, "app.kbc");
    let current = fs::read(release).unwrap();
    assert!(fs::read(&copy).unwrap() == current);
    let other = app(include_str!("fixtures/scalar-main.kgr"));
    let sibling = build_app(&other, target, &["--release"]);
    assert_ne!(release, sibling);
    let unrelated = [
        "debug/keep",
        "kagari/declarations/keep",
        "kagari/release/deps/untracked.kbc",
    ];
    for path in unrelated {
        target.write(path, "keep");
    }
    let clean = |name: &str| {
        project.run(&[
            "clean",
            "--target-dir",
            target.0.to_str().unwrap(),
            "--release",
            "-p",
            name,
        ])
    };
    let unknown = clean("unknown");
    assert_eq!(unknown.status.code(), Some(1), "{unknown:?}");
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("unknown workspace package"),
        "{unknown:?}"
    );
    assert!(copy.is_file() && Path::new(release).is_file());

    let cleaned = clean("app");
    assert!(cleaned.status.success(), "{cleaned:?}");
    let message = String::from_utf8_lossy(&cleaned.stderr);
    assert!(
        message.contains("Removed ") && message.contains("files, ") && message.contains(" total"),
        "{message}"
    );
    assert!(cleaned.stdout.is_empty());
    let empty = clean("app");
    assert!(empty.status.success(), "{empty:?}");
    assert_eq!(
        String::from_utf8_lossy(&empty.stderr).trim(),
        "Removed 0 files"
    );
    assert!(!copy.exists());
    assert!(!copy.with_file_name("current.build.json").exists());
    assert!(!Path::new(release).exists());
    let neighbor = immutable(&profile, &sibling, "kbc");
    assert!(fs::read(export(&profile, "app.kbc")).unwrap() == neighbor);
    immutable(&target.0.join("kagari/dev"), dev, "kbc");
    for path in ["first.kbc", "last.kbc"] {
        assert!(fs::read(project.0.join(path)).unwrap() == current);
    }
    for path in unrelated {
        assert_eq!(fs::read(target.0.join(path)).unwrap(), b"keep");
    }
    assert!(target.0.join("kagari/.lock").is_file());
}
