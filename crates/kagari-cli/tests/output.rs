use crate::{support::Project, ui::wire};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::{LinkError, NativeLinkFault};
use kagari_stdlib::portable;
use std::fs;

#[cfg(feature = "full-stdlib")]
#[test]
fn std_log_writes_only_to_stderr_from_source_and_a_stripped_application() {
    let project = Project::new();
    project.write("main.kgr", include_str!("fixtures/std-log.kgr"));
    let source = project.run(&["run", "main.kgr", "--quiet"]);
    assert!(source.status.success(), "{source:?}");
    assert!(source.stdout.is_empty());
    assert_eq!(source.stderr, b"Info \"app\" \"ready\" []\n");
    let built = project.run(&[
        "compile",
        "main.kgr",
        "--kind=app",
        "--single-file",
        "--std=log",
        "--profile=dev",
        "-o",
        "main.kapp",
    ]);
    assert!(built.status.success(), "{built:?}");
    fs::remove_file(project.0.join("main.kgr")).unwrap();
    let output = project.run(&["run", "main.kapp", "--quiet"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, b"Info \"app\" \"ready\" []\n");
}

#[test]
fn std_io_writes_exact_stdout_from_source_and_artifact() {
    let project = Project::new();
    project.write("single/output.kgr", include_str!("fixtures/std-io.kgr"));

    let output = project.run(&["run", "single/output.kgr", "--progress", "always"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(!project.0.join("target").exists());
    assert!(!project.0.join("single/target").exists());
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
    let standalone = project.run(&[
        "compile",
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
        "kg build and kg compile --single-file produced different packages"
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

    let eager = project.run(&["run", "--jit=eager", "single/output.kbc"]);
    if cfg!(feature = "jit") {
        assert_eq!(eager.status.code(), Some(0), "{eager:?}");
        assert_eq!(eager.stdout, artifact.stdout);
    } else {
        assert!(eager.stdout.is_empty(), "artifact must not execute");
        assert_eq!(eager.status.code(), Some(2));
        let diagnostic = String::from_utf8(eager.stderr).unwrap();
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
