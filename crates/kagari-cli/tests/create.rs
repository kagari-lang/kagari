use crate::support::Project;
use std::fs;

#[test]
fn new_application_runs_and_cannot_replace_an_existing_directory() {
    let project = Project::new();
    let created = project.run(&["new", "apps/hello-world"]);
    assert!(created.status.success(), "{created:?}");
    assert!(created.stdout.is_empty());
    let message = String::from_utf8(created.stderr).unwrap();
    assert!(
        message.contains("Created application `hello-world`")
            && message.contains("cd apps/hello-world")
            && message.contains("kg run"),
        "{message}"
    );
    assert!(!message.contains(['\r', '\x1b']));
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
    let log = String::from_utf8(run.stderr).unwrap();
    let (_, tail) = log.split_once("Compiling hello-world v0.1.0").unwrap();
    let (_, tail) = tail.split_once("Finished dev profile in ").unwrap();
    assert!(tail.contains("Running hello-world"), "{log}");

    let existing = project.run(&["new", "apps"]);
    assert_eq!(existing.status.code(), Some(1), "{existing:?}");
    assert!(String::from_utf8_lossy(&existing.stderr).contains("already exists"));
    assert!(!project.0.join("apps/Kagari.toml").exists());
}

#[test]
fn init_library_builds_in_current_directory_with_explicit_name() {
    let project = Project::new();
    let created = project.run(&["init", "--lib", "--name", "game-rules", "-q"]);
    assert!(created.status.success(), "{created:?}");
    assert!(created.stdout.is_empty() && created.stderr.is_empty());
    assert!(project.0.join("src/lib.kgr").is_file());
    assert!(!project.0.join("src/main.kgr").exists());
    let build = project.run(&["build", "-p", "game-rules", "--release"]);
    assert!(build.status.success(), "{build:?}");
    assert!(String::from_utf8_lossy(&build.stderr).contains("Finished release profile in "));
    let run = project.run(&["run", "--release"]);
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("missing `main` function"),
        "{run:?}"
    );
}

#[test]
fn add_member_preserves_workspace_and_rejects_duplicate_names_before_publication() {
    let project = Project::new();
    project.write(
        "base/Kagari.toml",
        "[package]\nname = 'base'\nversion = '1.0.0'\n",
    );
    project.write(
        "base/src/lib.kgr",
        include_str!("fixtures/standalone/bonus.kgr"),
    );
    project.write(
        "Kagari.toml",
        "# owned\r\n[workspace]\r\nmembers = [\r\n    'base', # keep\r\n] # packages\r\n",
    );
    let created = project.run(&["new", "apps/demo"]);
    assert!(created.status.success(), "{created:?}");
    assert!(String::from_utf8_lossy(&created.stderr).contains("Added to workspace"));
    let path = project.0.join("Kagari.toml");
    let updated = fs::read_to_string(&path).unwrap();
    assert_eq!(
        updated,
        "# owned\r\n[workspace]\r\nmembers = [\r\n    'base', # keep\r\n    \"apps/demo\",\r\n] # packages\r\n"
    );
    let run = project.run(&["run", "-p", "demo", "--quiet"]);
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert_eq!(run.stdout, b"Hello, Kagari!\n");
    assert!(run.stderr.is_empty());

    project.write("other/main.kgr", include_str!("fixtures/scalar-main.kgr"));
    let duplicate = project.run(&["init", "other", "--name", "demo"]);
    assert_eq!(duplicate.status.code(), Some(1), "{duplicate:?}");
    assert!(
        String::from_utf8_lossy(&duplicate.stderr)
            .contains("duplicate workspace package name demo")
    );
    assert_eq!(fs::read_to_string(path).unwrap(), updated);
    assert!(!project.0.join("other/Kagari.toml").exists());
    assert!(!project.0.join("other/.gitignore").exists());
}

#[test]
fn workspace_globs_exclusions_and_standalone_keep_parent_bytes() {
    let project = Project::new();
    let config = "[workspace]\nmembers = ['apps/*']\nexclude = ['apps/local']\n";
    project.write("Kagari.toml", config);
    let member = project.run(&["new", "apps/viewer", "--lib"]);
    assert!(member.status.success(), "{member:?}");
    let log = String::from_utf8(member.stderr).unwrap();
    assert!(
        log.contains("Member of workspace") && log.contains("kg build"),
        "{log}"
    );
    let conflict = project.run(&["new", "apps/conflict", "--standalone"]);
    assert_eq!(conflict.status.code(), Some(1), "{conflict:?}");
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("Exclude"));
    assert!(!project.0.join("apps/conflict").exists());
    let excluded = project.run(&["new", "apps/local"]);
    assert!(excluded.status.success(), "{excluded:?}");
    let standalone = project.run(&["new", "tools", "--standalone"]);
    assert!(standalone.status.success(), "{standalone:?}");
    assert_eq!(
        fs::read_to_string(project.0.join("Kagari.toml")).unwrap(),
        config
    );
    let run = project.run(&["run", "--manifest-path", "tools/Kagari.toml"]);
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert_eq!(run.stdout, b"Hello, Kagari!\n");
    let checked = project.run(&["check", "--workspace", "--message-format=json"]);
    assert!(checked.status.success(), "{checked:?}");
    crate::ui::wire::report(&checked, "check", [1, 0, 0]);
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
