use super::{Cli, Command, DisassemblyMode, FormatArgs, ProjectAction, ProjectArgs};
use crate::report::MessageFormat;
use clap::{Error, error::ErrorKind};
use kagari_bytecode::artifact::ArtifactKind;
use kagari_lint::{policy::Level, registry::LintId};
use rstest::rstest;
use std::iter;

fn parse(args: &[&str]) -> Result<Cli, Error> {
    Cli::parse(iter::once("kg").chain(args.iter().copied()))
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
#[case::json_source_check(&["check", "main.kgr", "--message-format", "json"], Command::Check { source: "main.kgr".into(), format: MessageFormat::Json })]
#[case::fmt_dash(&["fmt", "-", "--max-width", "80"], Command::Format { source: "-".into(), options: FormatArgs { max_width: Some(80), ..Default::default() } })]
#[case::fmt_stdin_flag(&["fmt", "--stdin"], Command::Format { source: "-".into(), options: FormatArgs::default() })]
fn project_source_and_stdin_modes(#[case] args: &[&str], #[case] expected: Command) {
    assert_eq!(parse(args).unwrap().command, expected);
}

#[rstest]
#[case::leading_option(&["--frozen", "build"])]
#[case::source_with_lock(&["check", "main.kgr", "--locked"])]
#[case::workspace_and_package(&["build", "--workspace", "-p", "game"])]
#[case::missing_manifest_value(&["run", "--manifest-path"])]
#[case::build_requires_source(&["build", "main.kbc"])]
#[case::wrong_output_kind(&["build", "--app", "main.kgr", "-o", "main.kbc"])]
#[case::application_rejects_aot(&["build", "--app", "--aot", "main.kgr", "-o", "bundle"])]
#[case::source_rejects_dependencies(&["run", "main.kgr", "--dep", "dep.kbc"])]
#[case::project_rejects_dependencies(&["run", "--dep", "dep.kbc"])]
#[case::release_on_artifact(&["run", "--release", "main.kbc"])]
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
#[case::zero_max_width(&["fmt", "file.kgr", "--max-width", "0"])]
#[case::lint_help_with_resolution(&["lint", "--list-rules", "--locked"])]
#[case::lint_help_with_json(&["lint", "--explain", "unused_binding", "--message-format", "json"])]
#[case::lint_help_with_override(&["lint", "--explain", "unused_binding", "-D", "warnings"])]
fn project_options_reject_invalid_combinations(#[case] args: &[&str]) {
    assert_eq!(parse(args).unwrap_err().exit_code(), 2, "{args:?}");
}

#[test]
fn jit_flags_use_the_last_setting() {
    let run = |first, last| parse(&["run", "main.kgr", first, last]).unwrap().jit;
    assert!(!run("--jit", "--no-jit"));
    assert!(run("--no-jit", "--jit"));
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
