//! Project selection and streamed case records observed at the process boundary.

use crate::{support::Project, ui::wire};

const EXECUTION: &str = include_str!("fixtures/test/execution.kgr");

fn workspace() -> Project {
    let project = Project::new();
    project.write("Kagari.toml", "[workspace]\nmembers=['app','admin']");
    for member in ["app", "admin"] {
        project.write(
            &format!("{member}/Kagari.toml"),
            &format!("[package]\nname='{member}'\nversion='1.0.0'"),
        );
    }
    project.write(
        "admin/src/lib.kgr",
        include_str!("fixtures/test/no-provider.kgr"),
    );
    project.write("app/src/lib.kgr", EXECUTION);
    project
}

fn run(project: &Project, args: &[&str], roots: [usize; 3], exit: i32) -> wire::Report {
    let mut command = vec!["test", "--message-format=json"];
    command.extend_from_slice(args);
    let output = project.run(&command);
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    wire::report(&output, "test", roots)
}

#[test]
fn dual_checks_keep_both_diagnostics_and_one_outcome_per_root() {
    let project = workspace();
    project.write(
        "app/src/lib.kgr",
        include_str!("fixtures/test/production-leak.kgr"),
    );
    project.write(
        "admin/src/lib.kgr",
        include_str!("fixtures/test/invalid.kgr"),
    );
    let output = project.run(&["check", "--workspace", "--message-format=json"]);
    let normal = wire::report(&output, "check", [1, 1, 0]);
    assert!(
        normal
            .diagnostics
            .iter()
            .all(|d| d.mode.is_none() && d.context == "app")
    );
    let check = || {
        project.run(&[
            "check",
            "--tests",
            "--workspace",
            "--incremental",
            "--message-format=json",
        ])
    };
    for output in [check(), check()] {
        let both = wire::report(&output, "check", [0, 2, 0]);
        assert!(both.diagnostics.iter().any(|d| d.context == "app"
            && d.mode.as_deref() == Some("normal")
            && d.message.contains("helper")));
        assert!(both.diagnostics.iter().any(|d| d.context == "admin"
            && d.mode.as_deref() == Some("test")
            && d.code == "E0064"));
        assert!(
            both.diagnostics
                .iter()
                .all(|d| d.mode.as_deref()
                    == Some(if d.context == "app" { "normal" } else { "test" }))
        );
    }
    let lint = project.run(&[
        "lint",
        "--tests",
        "-p",
        "admin",
        "-D",
        "unused_parameter",
        "--message-format=json",
    ]);
    let failed = wire::report(&lint, "lint", [0, 1, 0]);
    for code in ["E0064", "unused_parameter"] {
        assert!(
            failed.diagnostics.iter().any(|d| d.code == code
                && d.severity == "error"
                && d.mode.as_deref() == Some("test")),
            "{failed:?}"
        );
    }
}

#[test]
fn incomplete_test_module_prevents_lock_and_preserves_normal_diagnostics() {
    let project = workspace();
    project.write(
        "app/src/lib.kgr",
        "#[cfg(test)] mod missing; fn bad() -> i32 { true }",
    );
    let output = project.run(&["check", "-p", "app", "--tests", "--message-format=json"]);
    let result = wire::report(&output, "check", [0, 0, 1]);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.mode.as_deref() == Some("normal") && d.location.is_some())
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.mode.as_deref() == Some("test") && d.code == "KG_INPUT_INCOMPLETE")
    );
    assert!(!project.0.join("Kagari.lock").exists());
}

#[test]
fn lists_without_linking_and_runs_after_independent_preparation_and_case_failures() {
    let project = workspace();
    let list = run(&project, &["--workspace", "--list"], [2, 0, 0], 0);
    let names: Vec<_> = list.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "admin::needs_host",
            "app::a_fails",
            "app::b_passes",
            "app::c_message"
        ]
    );
    assert!(list.tests.iter().all(|t| t.status == "listed"
        && t.elapsed_ns.is_none()
        && t.error.is_none()
        && t.output.is_empty()));
    assert_eq!(list.filtered_out, 0);
    assert!(project.0.join("Kagari.lock").is_file());

    let result = run(
        &project,
        &["--workspace", "-j", "2", "--frozen"],
        [0, 2, 0],
        1,
    );
    assert!(
        result.diagnostics.iter().any(|d| d.context == "admin"
            && d.severity == "error"
            && d.message.contains("unavailable")),
        "{:?}",
        result.diagnostics
    );
    let [skipped, failed, passed, message] = result.tests.as_slice() else {
        panic!("expected four checked cases")
    };
    for (listed, executed) in list.tests.iter().zip(&result.tests) {
        assert_eq!(listed.name, executed.name);
        assert_eq!(listed.location, executed.location);
        assert_eq!(executed.context, executed.name.split("::").next().unwrap());
    }
    assert_eq!(skipped.status, "not_run");
    assert!(skipped.elapsed_ns.is_none());
    assert!(result.tests[1..].iter().all(|t| t.elapsed_ns.is_some()));
    assert_eq!(failed.status, "failed");
    let site = &failed.location;
    assert!(site.path.ends_with("src/lib.kgr"));
    assert_eq!(&EXECUTION[site.byte_start..site.byte_end], "a_fails");
    let error = failed.error.as_ref().unwrap();
    assert_eq!(error.kind, "AssertionFailed");
    assert!(!error.code.is_empty());
    assert!(failed.output_truncated);
    // One byte cannot hold another character. A later ASCII write cannot fill the gap.
    assert_eq!(failed.output.len(), 65535);
    assert!(failed.output.chars().all(|c| c == '界'));
    assert_eq!(passed.status, "passed");
    assert!(passed.error.is_none() && passed.output.is_empty());
    assert_eq!(message.status, "failed");
    let cause = message.error.as_ref().unwrap();
    assert_eq!(cause.kind, "ScriptPanic");
    assert!(cause.message.contains("message failed"));
    assert_eq!(message.output, "own output");
    assert!(!message.output_truncated);
    assert!(!project.0.join("target/kagari").exists());
}

#[test]
fn filters_globally_only_after_checking_and_allows_empty_selections() {
    let project = workspace();
    let matched = run(&project, &["--workspace", "app::b_"], [2, 0, 0], 0);
    assert_eq!(matched.filtered_out, 3);
    assert_eq!(matched.tests.len(), 1);
    assert_eq!(matched.tests[0].name, "app::b_passes");
    assert_eq!(matched.tests[0].status, "passed");

    let missed = run(
        &project,
        &["--workspace", "--list", "B_PASSES"],
        [2, 0, 0],
        1,
    );
    assert!(missed.tests.is_empty());
    assert_eq!(missed.filtered_out, 4);
    assert!(
        missed
            .diagnostics
            .iter()
            .any(|d| d.code == "KG_TEST_NO_MATCH")
    );

    project.write("app/src/lib.kgr", include_str!("fixtures/test/invalid.kgr"));
    let invalid = run(&project, &["-p", "app", "valid", "--list"], [0, 1, 0], 1);
    assert!(invalid.tests.is_empty());
    assert!(invalid.diagnostics.iter().any(|d| d.code == "E0064"));
    project.write("app/src/lib.kgr", "");
    let empty = run(&project, &["-p", "app"], [1, 0, 0], 0);
    assert!(empty.tests.is_empty());
    assert_eq!(empty.filtered_out, 0);
}

#[test]
fn incomplete_root_preserves_its_sibling_without_publishing_a_lock() {
    let project = workspace();
    project.write("admin/src/lib.kgr", "#[cfg(test)] mod missing;");
    let report = run(&project, &["--workspace", "b_passes"], [1, 0, 1], 1);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.context == "admin" && d.code == "KG_INPUT_INCOMPLETE")
    );
    assert_eq!(report.tests.len(), 1);
    assert_eq!(report.tests[0].status, "passed");
    assert!(!project.0.join("Kagari.lock").exists());
}
