//! Project builds publish immutable programs separately from user copies.

use crate::{support::Project, ui::wire};
use kagari_bytecode::artifact::ArtifactKind;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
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
    let mut run = vec!["run", server.path.as_str()];
    for path in server.dependencies.iter().rev() {
        immutable(profile, path, "kbc");
        run.extend(["--dep", path.as_str()]);
    }
    let result = source.run(&run);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"score=42\n");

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
        "-o",
        "blocked.kbc",
        "--quiet",
        "--color",
        "always",
        "--message-format",
        "json",
    ];
    let server = retry_export(&source, &profile, &json_args);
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

    let app = source.run(&["build", "--app", "-o", "server.kapp"]);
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
fn project_build_freezes_the_script_overflow_policy() {
    let project = app(include_str!("fixtures/tail-trap.kgr"));
    let target = Project::new();
    let run = project.run(&["run", "--overflow-checks", "off"]);
    assert!(run.status.success(), "{run:?}");

    let build = |options: &[&str]| build_app(&project, &target, options);
    let checked = build(&[]);
    let wrapping = build(&["--release"]);
    let release_first = build(&["--release", "--overflow-checks", "on", "-o", "first.kbc"]);
    let release_last = build(&["--overflow-checks", "on", "--release", "-o", "last.kbc"]);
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
    assert!(run.status.success(), "{run:?}");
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
