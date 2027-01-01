//! Strict project tooling configuration; never part of executable input identity.

use crate::CliError;
use kagari_format::Options;
use kagari_lint::{
    policy::{Level, Policy},
    registry::LintId,
};
use serde::Deserialize;
use std::{fs, io::ErrorKind, path::Path};
use toml::from_str;

pub(crate) const CONFIG_NAME: &str = "Kagari.tools.toml";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct ToolConfig {
    pub format: Options,
    pub lint: LintConfig,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct LintConfig {
    pub unused_binding: Option<Level>,
    pub unused_parameter: Option<Level>,
    pub unnecessary_var: Option<Level>,
    pub non_snake_case: Option<Level>,
    pub non_upper_camel_case: Option<Level>,
    pub non_upper_case_globals: Option<Level>,
    pub derived_hash_with_manual_eq: Option<Level>,
    pub suspicious_pattern: Option<Level>,
    pub unfulfilled_lint_expectations: Option<Level>,
}

impl LintConfig {
    pub fn apply(&self, policy: &mut Policy) {
        for (id, level) in [
            (LintId::UnusedBinding, self.unused_binding),
            (LintId::UnusedParameter, self.unused_parameter),
            (LintId::UnnecessaryVar, self.unnecessary_var),
            (LintId::NonSnakeCase, self.non_snake_case),
            (LintId::NonUpperCamelCase, self.non_upper_camel_case),
            (LintId::NonUpperCaseGlobals, self.non_upper_case_globals),
            (
                LintId::DerivedHashWithManualEq,
                self.derived_hash_with_manual_eq,
            ),
            (LintId::SuspiciousPattern, self.suspicious_pattern),
            (
                LintId::UnfulfilledLintExpectations,
                self.unfulfilled_lint_expectations,
            ),
        ] {
            if let Some(level) = level {
                policy.configured.insert(id, level);
            }
        }
    }
}

impl ToolConfig {
    pub fn load(root: &Path) -> Result<Self, CliError> {
        let path = root.join(CONFIG_NAME);
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text)
                .map_err(|message| CliError::message(2, format!("{}: {message}", path.display()))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(CliError::message(2, format!("{}: {error}", path.display()))),
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        from_str(text).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[test]
    fn config_is_strict_and_style_only() {
        let config = ToolConfig::parse(
            "[format]\nindent_width=2\nnewline='crlf'\n[lint]\nunused_binding='deny'\nderived_hash_with_manual_eq='allow'\nunfulfilled_lint_expectations='deny'",
        )
        .unwrap();
        assert_eq!(config.format.indent_width, 2);
        assert!(matches!(config.lint.unused_binding, Some(Level::Deny)));
        let mut policy = Policy::default();
        config.lint.apply(&mut policy);
        assert_eq!(
            policy.configured[&LintId::UnfulfilledLintExpectations],
            Level::Deny
        );
        assert_eq!(
            policy.configured[&LintId::DerivedHashWithManualEq],
            Level::Allow
        );
    }

    #[rstest]
    #[case::unknown_root("unknown=1")]
    #[case::unknown_format_key("[format]\nwidth=80")]
    #[case::unknown_indent_style("[format]\nindent_style='tab'")]
    #[case::unknown_lint_key("[lint]\nunused='allow'")]
    #[case::invalid_lint_level("[lint]\nunused_binding='off'")]
    fn config_rejects_invalid_fields_and_levels(#[case] text: &str) {
        assert!(ToolConfig::parse(text).is_err(), "{text}");
    }
}
