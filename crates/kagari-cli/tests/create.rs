use crate::support::Project;
use std::fs;

#[test]
fn new_application_runs_and_cannot_replace_an_existing_directory() {
    let project = Project::new();
    let created = project.run(&["new", "apps/hello-world"]);
    assert!(created.status.success(), "{created:?}");
    let app = project.0.join("apps/hello-world");
    assert_eq!(fs::read(app.join(".gitignore")).unwrap(), b"/target/\n");
    assert!(app.join("src/main.kgr").is_file());
    let run = project.run(&[
        "run",
        "--manifest-path",
        "apps/hello-world/Kagari.toml",
        "-p",
        "hello-world",
    ]);
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert_eq!(run.stdout, b"Hello, Kagari!\n");

    let existing = project.run(&["new", "apps"]);
    assert_eq!(existing.status.code(), Some(1), "{existing:?}");
    assert!(String::from_utf8_lossy(&existing.stderr).contains("already exists"));
    assert!(!project.0.join("apps/Kagari.toml").exists());
}

#[test]
fn init_library_builds_in_current_directory_with_explicit_name() {
    let project = Project::new();
    let created = project.run(&["init", "--lib", "--name", "game-rules"]);
    assert!(created.status.success(), "{created:?}");
    assert!(project.0.join("src/lib.kgr").is_file());
    assert!(!project.0.join("src/main.kgr").exists());
    let build = project.run(&["build", "-p", "game-rules"]);
    assert!(build.status.success(), "{build:?}");
}

#[test]
fn init_preserves_standalone_source_ignore_rules_and_existing_manifest() {
    let project = Project::new();
    let source = include_str!("fixtures/scalar-main.kgr");
    project.write("demo/main.kgr", source);
    project.write("demo/.gitignore", "/local/\n");
    let created = project.run(&["init", "demo"]);
    assert!(created.status.success(), "{created:?}");
    let manifest = project.0.join("demo/Kagari.toml");
    let original = fs::read(&manifest).unwrap();
    let again = project.run(&["init", "demo", "--lib"]);
    assert_eq!(again.status.code(), Some(1), "{again:?}");
    assert!(String::from_utf8_lossy(&again.stderr).contains("manifest already exists"));
    assert_eq!(fs::read(&manifest).unwrap(), original);
    assert!(!project.0.join("demo/src").exists());
    assert_eq!(
        fs::read(project.0.join("demo/main.kgr")).unwrap(),
        source.as_bytes()
    );
    assert_eq!(
        fs::read(project.0.join("demo/.gitignore")).unwrap(),
        b"/local/\n"
    );
    let run = project.run(&["run", "--manifest-path", "demo/Kagari.toml"]);
    assert_eq!(run.status.code(), Some(42), "{run:?}");
}

#[test]
fn invalid_name_and_blocked_source_directory_leave_no_package() {
    let project = Project::new();
    let invalid = project.run(&["new", "bad name"]);
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("--name"));
    assert!(!project.0.join("bad name").exists());

    project.write("demo/src", "keep");
    let blocked = project.run(&["init", "demo"]);
    assert_eq!(blocked.status.code(), Some(1), "{blocked:?}");
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("expected a directory"));
    assert_eq!(fs::read(project.0.join("demo/src")).unwrap(), b"keep");
    assert!(!project.0.join("demo/Kagari.toml").exists());
    assert!(!project.0.join("demo/.gitignore").exists());
}
