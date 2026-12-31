use super::{
    Cli, Command, DisassemblyMode, FormatArgs, JitMode, OutputOptions, ProjectAction, ProjectArgs,
};
use crate::report::{Color, MessageFormat, terminal::Progress};
use clap::{Error, error::ErrorKind};
use kagari::engine::source::driver::Profile;
use kagari_bytecode::artifact::ArtifactKind;
use kagari_format::IndentStyle;
use kagari_lint::{policy::Level, registry::LintId};
use rstest::rstest;
use std::{iter, num::NonZeroUsize};

fn parse(args: &[&str]) -> Result<Cli, Error> {
    Cli::parse(iter::once("kg").chain(args.iter().copied()))
}

#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
#[test]
fn debugger_rejects_non_loopback_before_loading() {
    for addr in ["0.0.0.0:0", "[::]:1234", "192.0.2.1:2345"] {
        let error = parse(&["debug", "main.kgr", "--listen", addr]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("loopback"));
    }
}

#[rstest]
#[case::default(&[], DisassemblyMode::All)]
#[case::list(&["--list-functions"], DisassemblyMode::ListFunctions)]
#[case::slot(&["--function", "@3"], DisassemblyMode::Function("@3".into()))]
#[case::raw_name(&["--function", "module::名前\u{202e}"], DisassemblyMode::Function("module::名前\u{202e}".into()))]
#[case::invalid_slot_passes_through(&["--function", "@bad"], DisassemblyMode::Function("@bad".into()))]
fn inspection_preserves_raw_selectors(
    #[case] options: &[&str],
    #[case] mode: DisassemblyMode,
    #[values(1, 2)] position: usize,
) {
    let mut args = vec!["inspect", "file.kbc"];
    args.splice(position..position, options.iter().copied());
    assert_eq!(
        parse(&args).unwrap().command,
        Command::Inspect {
            artifact: "file.kbc".into(),
            dependencies: Vec::new(),
            mode
        },
    );
}

#[test]
fn inspection_accepts_dash_path_after_terminator() {
    assert!(matches!(
        parse(&["inspect", "--", "--file.kbc"]).unwrap().command,
        Command::Inspect { artifact, .. } if artifact.to_str() == Some("--file.kbc")
    ));
}

#[rstest]
#[case::missing(&["inspect"], ErrorKind::MissingRequiredArgument)]
#[case::empty(&["inspect", ""], ErrorKind::InvalidValue)]
#[case::stdin(&["inspect", "-"], ErrorKind::ValueValidation)]
#[case::empty_selector(&["inspect", "file.kbc", "--function", ""], ErrorKind::InvalidValue)]
#[case::repeated_mode(&["inspect", "file.kbc", "--list-functions", "--list-functions"], ErrorKind::ArgumentConflict)]
#[case::combined_modes(&["inspect", "file.kbc", "--function", "@3", "--list-functions"], ErrorKind::ArgumentConflict)]
#[case::trailing_extra_operand(&["inspect", "file.kbc", "--", "--list-functions"], ErrorKind::UnknownArgument)]
#[case::list_on_run(&["run", "file.kbc", "--list-functions"], ErrorKind::UnknownArgument)]
#[case::jit_on_inspect(&["inspect", "file.kbc", "--jit"], ErrorKind::UnknownArgument)]
fn inspection_rejects_invalid_operands_and_modes(#[case] args: &[&str], #[case] kind: ErrorKind) {
    let error = parse(args).unwrap_err();
    assert_eq!(error.kind(), kind, "{args:?}: {error}");
    assert_eq!(error.exit_code(), 2);
}

#[rstest]
#[case::option(&["inspect", "file.kbc", "--unknown\n\u{202e}"])]
#[case::value(&["check", "--message-format", "invalid\n\u{202e}"])]
fn argument_errors_do_not_echo_control_characters(#[case] args: &[&str]) {
    let text = parse(args).unwrap_err().to_string();
    assert!(text.contains("\\n\\u{202e}"), "{text}");
    assert!(!text.contains('\u{202e}'), "{text}");
}

#[rstest]
#[case::frozen_build(&["build", "--frozen", "-p", "game", "--manifest-path", "project/Kagari.toml"], Command::Project { action: ProjectAction::Build(ArtifactKind::Package), options: ProjectArgs { packages: vec!["game".into()], locked: true, offline: true, manifest: Some("project/Kagari.toml".into()), ..Default::default() } })]
#[case::project_check(&["check", "--workspace"], Command::CheckProject { project: ProjectArgs { workspace: true, ..Default::default() } })]
#[case::project_test(
    &["test", "pkg::works", "--list", "-p", "pkg", "-p", "other", "-j2", "--frozen"],
    Command::Test {
        project: ProjectArgs {
            packages: vec!["pkg".into(), "other".into()],
            locked: true,
            offline: true,
            jobs: NonZeroUsize::new(2),
            ..Default::default()
        },
        filter: Some("pkg::works".into()),
        list: true,
    }
)]
#[case::fmt_dash(&["fmt", "-", "--max-width", "80", "--indent-style", "tabs"], Command::Format { source: "-".into(), options: FormatArgs { max_width: Some(80), indent_style: Some(IndentStyle::Tabs), ..Default::default() } })]
#[case::fmt_stdin_flag(&["fmt", "--stdin"], Command::Format { source: "-".into(), options: FormatArgs::default() })]
fn project_source_and_stdin_modes(#[case] args: &[&str], #[case] expected: Command) {
    assert_eq!(parse(args).unwrap().command, expected);
}

#[rstest]
#[case::default(&[], Profile::Dev)]
#[case::release(&["--release"], Profile::Release)]
#[case::explicit(&["--profile=release", "--overflow-checks=on", "--verify-export"], Profile::Release)]
fn project_build_keeps_the_store_separate_from_the_export(
    #[case] flags: &[&str],
    #[case] profile: Profile,
) {
    let mut args = vec!["build", "--target-dir", "shared", "-o", "dist/game.kbc"];
    args.extend_from_slice(flags);
    let Command::Project {
        action: ProjectAction::Build(ArtifactKind::Package),
        options,
    } = parse(&args).unwrap().command
    else {
        panic!("expected a project package build");
    };
    assert_eq!(options.target_dir, Some("shared".into()));
    assert_eq!(options.output, Some("dist/game.kbc".into()));
    assert_eq!(options.script.profile(), profile);
    assert_eq!(options.verify_export, flags.contains(&"--verify-export"));
}

#[test]
fn clean_defaults_to_every_member_and_both_profiles() {
    let all = Command::Clean {
        project: ProjectArgs {
            workspace: true,
            ..Default::default()
        },
        release: false,
    };
    assert_eq!(parse(&["clean"]).unwrap().command, all);
    assert_eq!(parse(&["clean", "--workspace"]).unwrap().command, all);
    let selected = parse(&[
        "clean",
        "--target-dir",
        "shared",
        "--release",
        "--manifest-path",
        "project/Kagari.toml",
        "--input-root",
        "project",
        "-p",
        "game",
        "-p",
        "tool",
    ])
    .unwrap();
    assert_eq!(
        selected.command,
        Command::Clean {
            project: ProjectArgs {
                target_dir: Some("shared".into()),
                manifest: Some("project/Kagari.toml".into()),
                input_root: Some("project".into()),
                packages: vec!["game".into(), "tool".into()],
                ..Default::default()
            },
            release: true,
        }
    );
}

#[test]
fn source_check_keeps_output_options_separate_from_the_command() {
    let cli = parse(&["check", "main.kgr", "--message-format", "json"]).unwrap();
    assert_eq!(
        cli.command,
        Command::Check {
            source: "main.kgr".into()
        }
    );
    assert_eq!(cli.output.message_format, MessageFormat::Json);
    assert_eq!(cli.output.color, Color::Auto);
    assert_eq!(cli.output.progress, Progress::Auto);
    assert!(!cli.output.quiet);
}

#[rstest]
#[case::lint(&["lint", "--message-format=short", "--color=always", "-q"], MessageFormat::Short, Color::Always, Progress::Auto, true)]
#[case::build(&["build", "--color", "never", "--progress=always"], MessageFormat::Human, Color::Never, Progress::Always, false)]
#[case::build_json(&["build", "main.kgr", "--message-format=json", "--quiet", "--progress=always"], MessageFormat::Json, Color::Auto, Progress::Always, true)]
#[case::run(&["run", "main.kgr", "--message-format", "short", "--progress", "never"], MessageFormat::Short, Color::Auto, Progress::Never, false)]
fn diagnostic_output_options(
    #[case] args: &[&str],
    #[case] message_format: MessageFormat,
    #[case] color: Color,
    #[case] progress: Progress,
    #[case] quiet: bool,
) {
    assert_eq!(
        parse(args).unwrap().output,
        OutputOptions {
            message_format,
            color,
            progress,
            error_limit: None,
            quiet,
        }
    );
}

#[rstest]
#[case::run(&["run", "main.kgr", "--message-format=json"], ErrorKind::InvalidValue)]
#[case::list_rules(&["lint", "--list-rules", "--color=auto"], ErrorKind::ArgumentConflict)]
#[case::list_rules_progress(&["lint", "--list-rules", "--progress=auto"], ErrorKind::ArgumentConflict)]
#[case::list_rules_quiet(&["lint", "--list-rules", "-q"], ErrorKind::ArgumentConflict)]
#[case::fmt(&["fmt", "--message-format=json"], ErrorKind::UnknownArgument)]
#[case::inspect(&["inspect", "main.kbc", "--message-format=short"], ErrorKind::UnknownArgument)]
fn unsupported_diagnostic_output_is_a_usage_error(#[case] args: &[&str], #[case] kind: ErrorKind) {
    let error = parse(args).unwrap_err();
    assert_eq!(error.kind(), kind, "{args:?}: {error}");
    assert_eq!(error.exit_code(), 2);
}

#[rstest]
#[case::leading_option(&["--frozen", "build"])]
#[case::check_file_jobs(&["check", "main.kgr", "--jobs", "2"])]
#[case::check_syntax_store(&["check", "--syntax-only", "main.kgr", "--incremental"])]
#[case::empty_test_filter(&["test", ""])]
#[case::check_tests_file(&["check", "--tests", "main.kgr"])]
#[case::check_tests_syntax(&["check", "--tests", "--syntax-only", "main.kgr"])]
#[case::lint_tests_file(&["lint", "main.kgr", "--tests"])]
#[case::lint_tests_list(&["lint", "--list-rules", "--tests"])]
#[case::extra_test_filter(&["test", "one", "two"])]
#[case::test_jobs_zero(&["test", "-j0"])]
#[case::test_selection_conflict(&["test", "-p", "game", "--workspace"])]
#[case::test_rejects_contracts(&["test", "--host-contract", "api=game"])]
#[case::test_rejects_reuse(&["test", "--incremental"])]
#[case::test_rejects_profile(&["test", "--release"])]
#[case::check_jobs_zero(&["check", "--jobs", "0"])]
#[case::check_conflicting_store(&["check", "--incremental", "--no-incremental"])]
#[case::source_with_lock(&["check", "main.kgr", "--locked"])]
#[case::binding_without_alias(&["check", "--host-contract", "api.contract"])]
#[case::binding_without_path(&["check", "--host-contract", "api="])]
#[case::binding_on_source(&["build", "main.kgr", "--host-contract", "api=game"])]
#[case::binding_on_syntax(&["check", "--syntax-only", "main.kgr", "--host-contract", "api=game"])]
#[case::binding_on_rule_list(&["lint", "--list-rules", "--host-contract", "api=game"])]
#[case::binding_on_application(&["build", "--app", "--host-contract", "api=game"])]
#[case::binding_on_run(&["run", "--host-contract", "api=game"])]
#[case::workspace_and_package(&["build", "--workspace", "-p", "game"])]
#[case::source_with_target_dir(&["build", "main.kgr", "--target-dir", "shared"])]
#[case::watch_source(&["build", "--watch", "main.kgr"])]
#[case::watch_application(&["build", "--watch", "--app"])]
#[case::watch_output_roots(&["build", "--watch", "-o", "live", "--target-dir", "tmp"])]
#[case::watch_incremental(&["build", "--watch", "--incremental"])]
#[case::watch_verify_export(&["build", "--watch", "--verify-export"])]
#[case::aot_verify_export(&["build", "--aot", "main.kgr", "-o", "bundle", "--verify-export"])]
#[case::run_verify_export(&["run", "--verify-export"])]
#[case::watch_json(&["build", "--watch", "--message-format=json"])]
#[case::watch_quiet(&["build", "--watch", "--quiet"])]
#[case::watch_short(&["build", "--watch", "--message-format=short"])]
#[case::run_file_with_target_dir(&["run", "main.kgr", "--target-dir", "shared"])]
#[case::run_artifact_with_cache(&["run", "main.kbc", "--incremental"])]
#[case::clean_workspace_and_package(&["clean", "--workspace", "-p", "game"])]
#[case::clean_rejects_resolution(&["clean", "--frozen"])]
#[case::clean_rejects_output(&["clean", "-o", "game.kbc"])]
#[case::missing_manifest_value(&["run", "--manifest-path"])]
#[case::build_requires_source(&["build", "main.kbc"])]
#[case::wrong_output_kind(&["build", "--app", "main.kgr", "-o", "main.kbc"])]
#[case::application_rejects_aot(&["build", "--app", "--aot", "main.kgr", "-o", "bundle"])]
#[case::source_rejects_dependencies(&["run", "main.kgr", "--dep", "dep.kbc"])]
#[case::project_rejects_dependencies(&["run", "--dep", "dep.kbc"])]
#[case::release_on_artifact(&["run", "--release", "main.kbc"])]
#[case::explicit_default_on_artifact(&["run", "--profile", "dev", "main.kbc"])]
#[case::override_on_application(&["run", "main.kapp", "--overflow-checks=on"])]
#[case::override_on_bundle(&["run", "--aot", "bundle", "--overflow-checks", "off"])]
#[case::unknown_overflow_policy(&["build", "--overflow-checks", "fast"])]
#[case::aot_requires_output(&["build", "--aot", "main.kgr"])]
#[case::aot_build_requires_source(&["build", "--aot", "-o", "bundle"])]
#[case::aot_run_requires_directory_operand(&["run", "--aot"])]
#[case::syntax_only_requires_source(&["check", "--syntax-only"])]
#[case::syntax_only_rejects_project_selection(&["check", "--syntax-only", "main.kgr", "--workspace"])]
#[case::stdin_with_file(&["fmt", "--stdin", "main.kgr"])]
#[case::stdin_with_project(&["fmt", "--stdin", "-p", "game"])]
#[case::stdin_flag_check(&["fmt", "--stdin", "--check"])]
#[case::stdin_dash_check(&["fmt", "-", "--check"])]
#[case::fmt_rejects_resolution(&["fmt", "--workspace", "--frozen"])]
#[case::invalid_indent_style(&["fmt", "file.kgr", "--indent-style", "tab"])]
#[case::lint_help_with_resolution(&["lint", "--list-rules", "--locked"])]
#[case::lint_help_with_json(&["lint", "--list-rules", "--message-format", "json"])]
#[case::lint_help_with_override(&["lint", "--list-rules", "-D", "warnings"])]
fn project_options_reject_invalid_combinations(#[case] args: &[&str]) {
    assert_eq!(parse(args).unwrap_err().exit_code(), 2, "{args:?}");
}

#[test]
fn execution_mode_is_explicit_and_unique() {
    assert_eq!(
        parse(&["run", "--jit=tiered", "main.kapp"]).unwrap().jit,
        JitMode::Tiered
    );
    assert_eq!(
        parse(&["run", "--jit=unknown"]).unwrap_err().kind(),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        parse(&["run", "--jit=eager", "--jit=off"])
            .unwrap_err()
            .kind(),
        ErrorKind::ArgumentConflict
    );
}

#[test]
fn lint_overrides_use_the_last_level_for_each_rule() {
    let cli = parse(&[
        "lint",
        "script.kgr",
        "-D",
        "unused_binding",
        "-W",
        "unused_binding",
        "-A",
        "unused_parameter",
        "-A",
        "unused_binding",
        "-D",
        "unused_parameter",
        "-D",
        "warnings",
    ])
    .unwrap();
    let Command::Lint { policy, .. } = cli.command else {
        panic!("expected a source lint command");
    };
    assert_eq!(
        policy.overrides[&LintId::parse("unused_binding").unwrap()],
        Level::Allow
    );
    assert_eq!(
        policy.overrides[&LintId::parse("unused_parameter").unwrap()],
        Level::Deny
    );
    assert!(policy.deny_warnings);
}
