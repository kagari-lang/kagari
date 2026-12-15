//! Offline diagnostic and lint help from the same registries as the producers.

use crate::CliError;
use kagari_lint::registry::{LintId, RULES, Rule};
use kagari_source::error_codes::{ALL, lookup};
use std::io::{self, Write};
use strsim::levenshtein;

pub(crate) fn list_rules() -> Result<(), CliError> {
    let mut output = io::stdout().lock();
    for rule in &RULES {
        rule_header(&mut output, rule).map_err(write_error)?;
    }
    Ok(())
}

fn rule_header(output: &mut impl Write, rule: &Rule) -> io::Result<()> {
    writeln!(
        output,
        "{} (default: {:?}, stage: {:?})",
        rule.name, rule.default_level, rule.stage
    )
}

fn write_error(error: io::Error) -> CliError {
    CliError::message(1, error.to_string())
}

pub(crate) fn run(query: &str) -> Result<(), CliError> {
    let mut output = io::stdout().lock();
    if let Some(spec) = lookup(query) {
        return writeln!(
            output,
            "{} ({}) — {}\n\n{}",
            spec.code.as_str(),
            spec.slug,
            spec.title,
            spec.explanation().trim_end()
        )
        .map_err(write_error);
    }
    if let Some(id) = LintId::parse(query) {
        let rule = id.rule();
        rule_header(&mut output, rule).map_err(write_error)?;
        return writeln!(
            output,
            "{}\nScope: {}\n{}\nLimitations: {}",
            rule.rationale, rule.scope, rule.example, rule.limitation
        )
        .map_err(write_error);
    }
    let mut message = format!(
        "unknown diagnostic or lint rule `{}`",
        query.escape_default()
    );
    if let Some(name) = nearest(query) {
        message.push_str(&format!("\nDid you mean `kg explain {name}`?"));
    }
    Err(CliError::message(2, message))
}

fn nearest(query: &str) -> Option<&'static str> {
    // Bound edit-distance work and avoid picking an arbitrary code on a tie.
    if query.len() > 64 || !query.is_ascii() {
        return None;
    }
    let candidates = ALL
        .iter()
        .flat_map(|spec| [spec.code.as_str(), spec.slug])
        .chain(RULES.iter().map(|rule| rule.name));
    let mut best = 3;
    let mut suggestion = None;
    for candidate in candidates {
        if query.len().abs_diff(candidate.len()) > 2 {
            continue;
        }
        let distance = levenshtein(query, candidate);
        if distance < best {
            best = distance;
            suggestion = Some(candidate);
        } else if distance == best {
            suggestion = None;
        }
    }
    suggestion
}

/// Append a single hint for an emitted compiler code, falling back to a lint.
pub(crate) fn hint<'a>(codes: impl IntoIterator<Item = &'a str>) -> String {
    let mut lint = None;
    for code in codes {
        if lookup(code).is_some_and(|spec| spec.code.as_str() == code) {
            return format!("\nFor more information, try `kg explain {code}`.");
        }
        if lint.is_none() {
            lint = LintId::parse(code);
        }
    }
    match lint {
        Some(id) => format!(
            "\nFor more information, try `kg explain {}`.",
            id.rule().name
        ),
        None => String::new(),
    }
}
