use super::*;
use crate::{policy::Level, registry::RULES, usage::binding_usage};

use kagari_base::identity::{MAX_IDENTITY_PATH_BYTES, ModuleIdentity, PackageId};
use kagari_core_source::include_foundation;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    diagnostic::Severity,
    error_codes,
    package::{PackageEnvironment, PackageScope},
    presentation::LabelStyle,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use std::{convert::identity, sync::Arc};

use rstest::rstest;

fn analyze(
    files: &[(&str, &str)],
    limit: usize,
) -> (SemanticDb, SourceDatabase, ProjectView, FileId) {
    analyze_with(files, limit, identity)
}

fn analyze_with(
    files: &[(&str, &str)],
    limit: usize,
    prepare: fn(SourceSnapshot) -> SourceSnapshot,
) -> (SemanticDb, SourceDatabase, ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let mut root = None;
    for (path, text) in files {
        let parts = if *path == "root" {
            Vec::new()
        } else {
            path.split('/').map(str::to_owned).collect()
        };
        let name = format!("{path}.kgr");
        sources
            .bind_module(&name, ModuleIdentity::new("test", parts).unwrap())
            .unwrap();
        let id = sources
            .set(&name, (*text).into(), SourceLayer::Base)
            .unwrap();
        root.get_or_insert(id);
    }
    let mut database = SemanticDb::default();

    database.set_max_semantic_diagnostics(limit);
    let snapshot = database
        .snapshot(prepare(sources.snapshot()), &Default::default())
        .unwrap();
    (database, sources, snapshot, root.unwrap())
}

fn with_core_future(source: SourceSnapshot) -> SourceSnapshot {
    // Async selects this canonical owner; the fixture's written import also needs its alias.
    let module = ModuleIdentity::new("kagari-core", ["future"]).unwrap();
    let aliases = [("core".to_owned(), module.package().clone())].into();
    let future = SourceFile::new_in_module(
        "kagari-core:///core/future.kgr",
        include_str!("../../../library/core/core/future.kgr"),
        module,
    )
    .unwrap();
    let mut assembly = source.assembly();
    assembly
        .add_files([Arc::new(future)])
        .add_common_aliases(&aliases);
    assembly.finish(&Default::default()).unwrap()
}

fn codes(records: &[DiagnosticRecord], code: &str) -> usize {
    records.iter().filter(|record| record.code == code).count()
}

fn with_tests(source: SourceSnapshot) -> SourceSnapshot {
    let scope = PackageScope {
        test: true,
        ..Default::default()
    };
    source.with_packages(PackageEnvironment::new([(PackageId::new("test"), scope)].into()).unwrap())
}

fn default_records(snapshot: &ProjectView, root: FileId) -> Vec<DiagnosticRecord> {
    let cancel = CancellationToken::default();
    lint(snapshot, root, &cancel)
        .unwrap()
        .replay(&Policy::default(), &cancel)
        .unwrap()
}

#[test]
fn static_partial_facts_exclude_broken_initializers() {
    let (_, _, snapshot, root) = analyze(
        &[(
            "root",
            include_str!("../tests/fixtures/static-partial-facts.kgr"),
        )],
        0,
    );
    assert!(snapshot.check_program(root, &Default::default()).is_err());
    let records = default_records(&snapshot, root);
    assert_eq!(codes(&records, "unused_binding"), 1, "{records:?}");
    let cancel = CancellationToken::default();
    let module = snapshot.module(root).unwrap();
    let usage = binding_usage(module.analyze(&cancel).unwrap().facts(), &cancel).unwrap();
    assert_eq!(usage.len(), 2, "{usage:?}");
    let used = usage
        .iter()
        .find(|binding| binding.declaration.name == "used")
        .unwrap();
    assert_eq!(used.reads, 1);
    let unused = usage
        .iter()
        .find(|binding| binding.declaration.name == "unused")
        .unwrap();
    assert_eq!(unused.reads, 0);
    assert_eq!(
        unused.declaration.source_location().unwrap(),
        records[0].span.unwrap()
    );
}

#[rstest]
#[case::body_error_limit_zero(0, "fn broken()->i32{if val _ = 1 {} true}", 1)]
#[case::body_error_limit_one(1, "fn broken()->i32{true}", 1)]
#[case::body_error_limit_hundred(100, "fn broken()->i32{true}", 1)]
#[case::shared_type_error_limit_zero(0, "fn broken(value:Missing){}", 0)]
#[case::shared_type_error_limit_one(1, "fn broken(value:Missing){}", 0)]
#[case::shared_type_error_limit_hundred(100, "fn broken(value:Missing){}", 0)]
fn partial_facts_and_truncation_do_not_authorize_semantic_rules(
    #[case] limit: usize,
    #[case] broken: &str,
    #[case] expected: usize,
) {
    let text = format!(
        "{broken} fn healthy()->i32{{val unused=1; if val _ = 1 {{}} 42}} struct bad_type {{}}"
    );
    let (_, _, snapshot, root) = analyze(&[("root", &text)], limit);
    assert!(snapshot.check_program(root, &Default::default()).is_err());
    let records = default_records(&snapshot, root);
    assert!(records.iter().all(|finding| !finding.truncated));
    assert_eq!(codes(&records, "unused_binding"), expected, "{records:?}");
    assert_eq!(
        codes(&records, "suspicious_pattern"),
        expected,
        "{records:?}"
    );
    assert_eq!(
        codes(&records, "non_upper_camel_case"),
        1,
        "syntax rules remain available"
    );
}

#[test]
fn invalid_child_facts_do_not_authorize_semantic_rules() {
    let (_, _, snapshot, root) = analyze(
        &[
            ("root", "mod child; fn healthy(){val unused=1;}"),
            ("child", "fn broken(value:Missing){}"),
        ],
        0,
    );
    assert!(snapshot.check_program(root, &Default::default()).is_err());
    assert_eq!(
        codes(&default_records(&snapshot, root), "unused_binding"),
        0
    );
}

#[test]
fn policy_inherits_external_and_inline_modules_and_validates_even_when_allowed() {
    let (_, sources, snapshot, root) = analyze(
        &[
            (
                "root",
                r#"#[allow(unused_parameter)] mod child; #[allow(unused_parameter)] mod inline { fn quiet(value:i32){} #[warn(unused_parameter)] fn loud(value:i32){} }"#,
            ),
            (
                "child",
                r#"fn quiet(value:i32){} #[warn(unused_parameter)] fn loud(value:i32){} #[deny(unknown)] fn invalid(value:i32){}"#,
            ),
        ],
        100,
    );
    let child = sources.file_id("child.kgr").unwrap();
    let cancel = CancellationToken::default();
    let scoped = lint_files(&snapshot, [child], &cancel)
        .unwrap()
        .replay(&Policy::default(), &cancel)
        .unwrap();
    assert!(snapshot.module(root).unwrap().checked_analysis().is_none());
    let inline = lint_files(&snapshot, [root, root], &cancel)
        .unwrap()
        .replay(&Policy::default(), &cancel)
        .unwrap();
    // Ordinary language checking leaves policy validation to lint.
    snapshot.check_program(root, &Default::default()).unwrap();
    let evidence = lint(&snapshot, root, &cancel).unwrap();
    let records = evidence.replay(&Policy::default(), &cancel).unwrap();
    assert_eq!(codes(&records, "unused_parameter"), 2, "{records:?}");
    assert_eq!(codes(&records, "KG_LINT_POLICY"), 1, "{records:?}");
    assert_eq!(
        inline,
        records
            .iter()
            .filter(|item| item.span.is_some_and(|span| span.file == root))
            .cloned()
            .collect::<Vec<_>>()
    );
    assert_eq!(
        scoped,
        records
            .iter()
            .filter(|item| item.span.is_some_and(|span| span.file == child))
            .cloned()
            .collect::<Vec<_>>()
    );
    let mut policy = Policy::default();
    policy
        .configured
        .insert(LintId::UnusedParameter, Level::Deny);
    assert_eq!(evidence.replay(&policy, &cancel).unwrap(), records);
    policy.deny_warnings = true;
    policy
        .overrides
        .insert(LintId::UnusedParameter, Level::Allow);
    let records = evidence.replay(&policy, &cancel).unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].severity, Severity::Error);
    assert_eq!(records[0].code, "KG_LINT_POLICY");
    policy
        .overrides
        .insert(LintId::UnusedParameter, Level::Warn);
    let forced = evidence.replay(&policy, &cancel).unwrap();
    assert_eq!(codes(&forced, "unused_parameter"), 5);
    assert!(
        forced
            .iter()
            .all(|record| record.severity == Severity::Error)
    );
}

#[test]
fn derived_hash_uses_unopened_sibling_headers_and_policy_at_the_request() {
    let model = include_str!("../tests/fixtures/rules/derive-model.kgr");
    let manual = include_str!("../tests/fixtures/rules/derive-manual.kgr");
    let (mut db, mut sources, snapshot, root) = analyze_with(
        &[
            ("root", "mod model; mod manual;"),
            ("model", model),
            ("manual", manual),
        ],
        100,
        |source| include_foundation(source, &Default::default()).unwrap(),
    );
    let model_id = sources.file_id("model.kgr").unwrap();
    let manual_id = sources.file_id("manual.kgr").unwrap();
    let cancel = CancellationToken::default();
    let evidence = lint_files(&snapshot, [model_id], &cancel).unwrap();
    assert!(
        snapshot
            .module(manual_id)
            .unwrap()
            .checked_analysis()
            .is_none()
    );
    snapshot.check_program(root, &cancel).unwrap();
    let records = evidence.replay(&Policy::default(), &cancel).unwrap();
    assert_eq!(records, default_records(&snapshot, root));
    let [warning] = records.as_slice() else {
        panic!("expected a single mixed implementation warning: {records:?}");
    };
    assert_eq!(warning.code, "derived_hash_with_manual_eq");
    assert_eq!(warning.severity, Severity::Warning);
    let site = warning.span.unwrap();
    assert_eq!(site.file, model_id);
    assert_eq!(site.range.start, model.find("Hash").unwrap());
    assert_eq!(&model[site.range.start..site.range.end], "Hash");
    let [label] = warning.labels.as_slice() else {
        panic!("expected only the matching handwritten implementation");
    };
    assert_eq!(label.style, LabelStyle::Secondary);
    assert_eq!(label.span.file, manual_id);
    assert_eq!(
        label.span.revision,
        snapshot.source(manual_id).unwrap().revision()
    );
    let start = manual.find("impl Compare for ModelKey").unwrap();
    assert_eq!(label.span.range.start, start);
    assert_eq!(label.span.range.end, manual.trim_end().len());
    let mut policy = Policy::default();
    policy
        .overrides
        .insert(LintId::DerivedHashWithManualEq, Level::Deny);
    let forced = evidence.replay(&policy, &cancel).unwrap();
    assert_eq!(forced.len(), 2, "{forced:?}");
    assert!(
        forced
            .iter()
            .all(|record| record.severity == Severity::Error)
    );

    // The remaining handwritten Key<T> belongs to a different module.
    sources
        .set("manual.kgr", manual[..start].into(), SourceLayer::Base)
        .unwrap();
    let edited = db
        .snapshot(
            include_foundation(sources.snapshot(), &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
    edited.check_program(root, &cancel).unwrap();
    let scoped = lint_files(&edited, [model_id], &cancel)
        .unwrap()
        .replay(&Policy::default(), &cancel)
        .unwrap();
    assert!(scoped.is_empty(), "{scoped:?}");
    assert_eq!(scoped, default_records(&edited, root));
}

#[test]
fn expectations_replay_reasons_and_cli_overrides_without_a_snapshot() {
    let source = include_str!("../tests/fixtures/rules/expectations.kgr");
    let (_, _, snapshot, root) = analyze(&[("root", source)], 100);
    let cancel = CancellationToken::default();
    snapshot.check_program(root, &cancel).unwrap();
    let evidence = lint(&snapshot, root, &cancel).unwrap();
    drop(snapshot);
    let mut policy = Policy::default();
    policy
        .configured
        .insert(LintId::UnusedBinding, Level::Allow);
    let records = evidence.replay(&policy, &cancel).unwrap();
    let [missing, strict, ordinary, field, variant] = records.as_slice() else {
        panic!("{records:?}");
    };
    assert_eq!(missing.code, "unfulfilled_lint_expectations");
    assert_eq!(missing.severity, Severity::Warning);
    assert!(missing.message.contains("unused_binding"));
    assert!(missing.message.contains("Keep callback signature"));
    assert_eq!(missing.span.unwrap().range.start, 0);
    assert_eq!(strict.code, "unused_parameter");
    assert_eq!(strict.severity, Severity::Error);
    assert!(strict.notes.iter().any(|s| s == "Use all arguments"));
    assert_eq!(ordinary.code, "unused_parameter");
    assert!(ordinary.message.contains("argument"));
    assert_eq!(field.code, "non_snake_case");
    assert!(field.message.contains("SecondField"));
    assert_eq!(variant.code, "non_upper_camel_case");
    let range = variant.span.unwrap().range;
    assert_eq!(&source[range.start..range.end], "third_status");
    policy.deny_warnings = true;
    assert_eq!(
        evidence.replay(&policy, &cancel).unwrap()[0].severity,
        Severity::Error
    );
    policy.overrides.insert(LintId::UnusedBinding, Level::Deny);
    policy
        .overrides
        .insert(LintId::UnusedParameter, Level::Warn);
    let forced = evidence.replay(&policy, &cancel).unwrap();
    assert_eq!(codes(&forced, "unfulfilled_lint_expectations"), 0);
    assert_eq!(codes(&forced, "unused_parameter"), 3);
}

#[test]
fn invalid_attributes_never_apply_a_valid_prefix() {
    let source = include_str!("../tests/fixtures/rules/invalid-attributes.kgr");
    let (_, _, snapshot, root) = analyze(&[("root", source)], 100);
    snapshot.check_program(root, &Default::default()).unwrap();
    let records = default_records(&snapshot, root);
    assert_eq!(codes(&records, "KG_LINT_POLICY"), 8, "{records:?}");
    assert_eq!(codes(&records, "unused_parameter"), 6);
    assert_eq!(records.len(), 14);
}

#[test]
fn skipped_bodies_and_unopened_modules_do_not_disprove_expectations() {
    let (_, sources, snapshot, root) = analyze(
        &[
            (
                "root",
                include_str!("../tests/fixtures/rules/expect-root.kgr"),
            ),
            (
                "child",
                include_str!("../tests/fixtures/rules/expect-child.kgr"),
            ),
        ],
        100,
    );
    let cancel = CancellationToken::default();
    assert!(snapshot.check_program(root, &cancel).is_err());
    for file in [root, sources.file_id("child.kgr").unwrap()] {
        let records = lint_files(&snapshot, [file], &cancel)
            .unwrap()
            .replay(&Policy::default(), &cancel)
            .unwrap();
        assert!(records.is_empty(), "{records:?}");
    }
    let records = default_records(&snapshot, root);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].code, "unfulfilled_lint_expectations");
    assert_eq!(records[0].span.unwrap().range.start, 0);
}

#[test]
fn recovered_policy_payload_is_rejected_without_suppressing_findings() {
    let source = include_str!("../tests/fixtures/recovered-policy.kgr");
    let (_, _, snapshot, root) = analyze(&[("root", source)], 100);
    assert!(snapshot.check_program(root, &Default::default()).is_err());
    let records = default_records(&snapshot, root);
    assert_eq!(codes(&records, "non_upper_camel_case"), 1, "{records:?}");
    let errors = records
        .iter()
        .filter(|record| record.code == "KG_LINT_POLICY")
        .collect::<Vec<_>>();
    let [error] = errors.as_slice() else {
        panic!("one invalid policy diagnostic expected: {records:?}");
    };
    assert_eq!(error.severity, Severity::Error);
    assert_eq!(
        error.message,
        "allow expects one or more lint names and an optional trailing string reason"
    );
    let span = error.span.as_ref().unwrap();
    assert_eq!(
        &source[span.range.start..span.range.end],
        "#[allow(non_upper_camel_case unused_binding)]"
    );
}

#[test]
fn changing_lint_levels_does_not_suppress_language_errors() {
    let (_, _, snapshot, root) = analyze(
        &[("root", "fn broken()->i32{true} fn healthy(){val unused=1;}")],
        100,
    );
    for rule in RULES {
        assert!(error_codes::lookup(rule.name).is_none(), "{}", rule.name);
    }
    let cancel = CancellationToken::default();
    let evidence = lint(&snapshot, root, &cancel).unwrap();
    assert!(snapshot.check_program(root, &cancel).is_err());
    drop(snapshot);

    let mut policy = Policy::default();
    policy
        .configured
        .insert(LintId::UnusedBinding, Level::Allow);
    assert!(evidence.replay(&policy, &cancel).unwrap().is_empty());
    policy.configured.insert(LintId::UnusedBinding, Level::Warn);
    let warn = evidence.replay(&policy, &cancel).unwrap();
    assert_eq!(warn.len(), 1);
    assert_eq!(warn[0].severity, Severity::Warning);
    policy.configured.insert(LintId::UnusedBinding, Level::Deny);
    let denied = evidence.replay(&policy, &cancel).unwrap();
    assert_eq!(denied.len(), 1);
    assert_eq!(denied[0].severity, Severity::Error);
    assert_eq!(denied[0].code, "unused_binding");
    assert_eq!(warn[0].code, denied[0].code);
    assert_eq!(denied[0].slug, None);
    assert_eq!(denied[0].span, warn[0].span);
    assert_eq!(evidence.replay(&Policy::default(), &cancel).unwrap(), warn);
    policy.deny_warnings = true;
    policy.overrides.insert(LintId::UnusedBinding, Level::Allow);
    assert!(evidence.replay(&policy, &cancel).unwrap().is_empty());
}

#[test]
fn pre_cancelled_lint_returns_no_findings() {
    let (_, _, snapshot, root) = analyze(
        &[(
            "root",
            include_str!("../tests/fixtures/rules/valid-names-and-malformed-policy.kgr"),
        )],
        100,
    );
    snapshot.check_program(root, &Default::default()).unwrap();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        lint(&snapshot, root, &cancel),
        Err(LintError::Cancelled)
    ));
    let evidence = lint(&snapshot, root, &Default::default()).unwrap();
    assert!(matches!(
        evidence.replay(&Policy::default(), &cancel),
        Err(LintError::Cancelled)
    ));
}

#[rstest]
#[case::unknown("tool::unknown", false)]
#[case::policy("allow", true)]
fn external_module_policy_reports_unrepresentable_child(#[case] name: &str, #[case] policy: bool) {
    let path = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    let source = format!(r#"#[{name}(non_upper_camel_case)] mod child; struct bad_type {{}}"#);
    let (_, _, snapshot, root) = analyze(&[(&path, &source)], 100);
    let result = lint(&snapshot, root, &Default::default());
    if policy {
        assert!(matches!(
            result,
            Err(LintError::ModuleIdentity(
                ModuleIdentityError::PathByteLimit
            ))
        ));
    } else {
        let records = result
            .unwrap()
            .replay(&Policy::default(), &Default::default())
            .unwrap();
        let [finding] = records.as_slice() else {
            panic!("expected only the independent naming finding: {records:?}");
        };
        assert_eq!(finding.code, "non_upper_camel_case");
    }
}

#[test]
fn suspicious_patterns_distinguish_constructors_and_bindings() {
    let source = include_str!("../tests/fixtures/rules/suspicious-pattern.kgr");
    let (_, _, snapshot, root) = analyze(&[("root", source)], 100);
    snapshot.check_program(root, &Default::default()).unwrap();
    let records = default_records(&snapshot, root);
    let expected = [
        ("token = t", "token", "`if val`"),
        ("(x, _) =", "(x, _)", "`while val`"),
        ("token, ready }", "token", "constructor"),
        ("ready } =>", "ready", "constructor"),
        ("limit => limit", "limit", "constant"),
    ];
    assert_eq!(records.len(), expected.len(), "{records:?}");
    for (record, (anchor, text, reason)) in records.iter().zip(expected) {
        assert_eq!(record.code, "suspicious_pattern");
        assert_eq!(record.severity, Severity::Warning);
        let range = record.span.unwrap().range;
        assert_eq!(range.start, source.find(anchor).unwrap());
        assert_eq!(&source[range.start..range.end], text);
        assert!(record.message.contains(reason), "{record:?}");
        assert!(record.suggestions.is_empty());
    }
}

#[test]
fn patterns_and_struct_update_capture_preserve_usage() {
    let source = include_str!("../tests/fixtures/rules/patterns-and-struct-update-capture.kgr");
    let (_, _, snapshot, root) = analyze(&[("root", source)], 100);
    snapshot.check_program(root, &Default::default()).unwrap();
    let records = default_records(&snapshot, root);
    assert_eq!(codes(&records, "unused_binding"), 1, "{records:?}");
    assert_eq!(codes(&records, "unnecessary_var"), 1, "{records:?}");
    let cancel = CancellationToken::default();
    let module = snapshot.module(root).unwrap();
    let usage = binding_usage(module.analyze(&cancel).unwrap().facts(), &cancel).unwrap();
    for name in ["left", "right"] {
        let binding = usage
            .iter()
            .find(|binding| binding.declaration.name == name)
            .unwrap();
        assert!(
            binding.mutable && binding.initialized && binding.captured,
            "{binding:?}"
        );
        assert_eq!(binding.writes, 1, "{binding:?}");
        assert!(binding.reads > 0, "{binding:?}");
    }
    let base = usage
        .iter()
        .find(|binding| binding.declaration.name == "base")
        .unwrap();
    assert_eq!(base.reads, 1);
    assert_eq!(base.writes, 0);
    assert!(base.captured);
    // The update still evaluates its base when all fields are supplied.
    let value = usage
        .iter()
        .find(|binding| binding.declaration.name == "value")
        .unwrap();
    assert!(value.mutable && !value.captured);
    assert_eq!((value.reads, value.writes), (2, 1));
    let read_only: Vec<_> = usage
        .iter()
        .filter(|binding| {
            binding.declaration.source_location().unwrap().range.start
                > source.find("fn read_only").unwrap()
        })
        .collect();
    let [readonly] = read_only.as_slice() else {
        panic!("one read-only binding expected, not a wildcard: {read_only:?}");
    };
    assert_eq!(readonly.declaration.name, "readonly");
    assert!(!readonly.mutable);
    assert_eq!(readonly.reads, 1);
    assert_eq!(readonly.writes, 0);
}

#[test]
fn declaration_naming_and_trait_contracts() {
    let source = include_str!("../tests/fixtures/rules/declaration-naming-and-trait-contracts.kgr");
    let (_, _, snapshot, root) = analyze(&[("root", source)], 100);
    snapshot.check_program(root, &Default::default()).unwrap();
    let records = default_records(&snapshot, root);
    let mut names: Vec<_> = records
        .iter()
        .filter(|record| record.code == "non_upper_camel_case")
        .map(|record| {
            let range = record.span.unwrap().range;
            &source[range.start..range.end]
        })
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "bad_alias",
            "bad_alias_param",
            "bad_enum",
            "bad_generic",
            "bad_host",
            "bad_native",
            "bad_trait",
            "bad_type",
            "bad_variant",
        ]
    );
    for (code, count) in [
        ("KG_LINT_POLICY", 0),
        ("non_upper_case_globals", 1),
        ("non_snake_case", 5),
        ("unused_parameter", 0),
    ] {
        assert_eq!(codes(&records, code), count, "{records:?}");
    }
}

#[rstest]
#[case::reads_shadowing_captures_places(include_str!("../tests/fixtures/rules/reads-shadowing-captures-places.kgr"), &[("unused_binding", 2), ("unused_parameter", 1), ("unnecessary_var", 2)], identity)]
#[case::async_block_capture(include_str!("../tests/fixtures/rules/async-block-capture.kgr"), &[("unused_binding", 1), ("unused_parameter", 0), ("unnecessary_var", 0)], with_core_future)]
#[case::local_function_usage_and_lexical_policy(include_str!("../tests/fixtures/rules/local-function-usage-and-lexical-policy.kgr"), &[("unused_binding", 1), ("unused_parameter", 2), ("non_snake_case", 1)], identity)]
#[case::eligible_static_initializers(include_str!("../tests/fixtures/rules/eligible-static-initializers.kgr"), &[("non_upper_case_globals", 1), ("non_snake_case", 1), ("unused_binding", 1), ("unnecessary_var", 1), ("KG_LINT_POLICY", 0)], identity)]
#[case::valid_names_and_malformed_policy(include_str!("../tests/fixtures/rules/valid-names-and-malformed-policy.kgr"), &[("KG_LINT_POLICY", 5), ("non_upper_camel_case", 0), ("non_upper_case_globals", 0), ("non_snake_case", 1), ("unused_parameter", 1), ("unused_binding", 1)], identity)]
#[case::test_selection_normal(include_str!("../tests/fixtures/rules/test-selection.kgr"), &[("non_snake_case", 1), ("non_upper_camel_case", 0), ("KG_LINT_POLICY", 0)], identity)]
#[case::test_selection_test(include_str!("../tests/fixtures/rules/test-selection.kgr"), &[("non_snake_case", 4), ("non_upper_camel_case", 1), ("KG_LINT_POLICY", 1)], with_tests)]
fn ordinary_rules(
    #[case] source: &str,
    #[case] expected: &[(&str, usize)],
    #[case] prepare: fn(SourceSnapshot) -> SourceSnapshot,
) {
    let (_, _, snapshot, root) = analyze_with(&[("root", source)], 100, prepare);
    snapshot.check_program(root, &Default::default()).unwrap();
    let records = default_records(&snapshot, root);
    for &(code, count) in expected {
        assert_eq!(codes(&records, code), count, "{records:?}");
    }
}
