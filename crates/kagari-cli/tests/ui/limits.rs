//! Display limits apply to sorted errors after lint policy, across one request.

use super::wire;
use crate::support::Project;
use std::fmt::Write;

#[test]
fn error_limits_preserve_warnings_and_all_collected_json_records() {
    let project = Project::new();
    // Place warnings on either side of more than one page of denied lints.
    let mut source = String::from("fn work(before: i32) {\n");
    for index in 0..31 {
        writeln!(source, "    val unused_{index} = {index};").unwrap();
    }
    source.push_str("}\nfn broken() -> i32 { true }\nfn finish(after: i32) {}\n");
    project.write("many.kgr", &source);
    let lint = |extra: &[&str]| {
        let mut args = vec!["lint", "many.kgr", "-D", "unused_binding"];
        args.extend_from_slice(extra);
        let output = project.run(&args);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        output
    };

    let human = lint(&[]);
    assert!(human.stdout.is_empty());
    let text = String::from_utf8(human.stderr).unwrap();
    assert_eq!(text.matches("error[unused_binding]").count(), 30);
    assert_eq!(text.matches("warning[unused_parameter]").count(), 2);
    assert!(!text.contains("error[E0229]"));
    assert!(text.contains("2 more errors omitted"));
    assert!(text.contains("Errors by code: unused_binding (31), E0229 (1)"));
    assert!(text.contains("Warnings by code: unused_parameter (2)"));
    assert!(text.contains("32 errors, 2 warnings"));

    let short = |limit: &str| {
        let output = lint(&[
            "--message-format",
            "short",
            "--quiet",
            "--error-limit",
            limit,
        ]);
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    };
    let full = short("0");
    let all: Vec<_> = full.lines().collect();
    assert_eq!(all.len(), 34);
    assert!(all[0].contains("warning[unused_parameter]"));
    assert!(
        all[1..32]
            .iter()
            .all(|line| line.contains("error[unused_binding]"))
    );
    assert!(all[32].contains("error[E0229]"));
    assert!(all[33].contains("warning[unused_parameter]"));
    let limited = short("2");
    let shown: Vec<_> = limited.lines().collect();
    assert_eq!(shown.len(), 5);
    assert_eq!(shown[..3], all[..3]);
    assert_eq!(shown[3], all[33]);
    assert!(shown[4].starts_with("30 more errors omitted"));

    let json = lint(&["--message-format", "json"]);
    let report = wire::report(&json, "lint", [0, 1, 0]);
    assert_eq!(report.diagnostics.len(), all.len());
    for (record, line) in report.diagnostics.iter().zip(all) {
        let location = record.location.as_ref().unwrap();
        let number = source[..location.byte_start].matches('\n').count() + 1;
        assert!(line.contains(&format!("{}[{}]", record.severity, record.code)));
        assert!(line.contains(&format!("many.kgr:{number}:")), "{line:?}");
    }
}

#[test]
fn json_rejects_an_explicit_display_limit_even_when_unlimited() {
    let project = Project::new();
    project.write("main.kgr", include_str!("../fixtures/scalar-main.kgr"));
    for output in [
        project.run(&[
            "check",
            "main.kgr",
            "--error-limit",
            "0",
            "--message-format",
            "json",
        ]),
        project.run(&[
            "compile",
            "main.kgr",
            "--message-format",
            "json",
            "--error-limit",
            "2",
        ]),
    ] {
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("--error-limit") && error.contains("json"),
            "{error}"
        );
    }
    assert!(!project.0.join("main.kbc").exists());
}
