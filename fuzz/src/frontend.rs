//! Frontend fuzzing with valid source, targeted syntax/type errors, and raw text.

use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_compiler::{
    bytecode::compact_emit::{EmitError, FunctionError, emit},
    source::{
        admission::{AdmissionError, CheckedCompilation},
        lower::MirLoweringError,
        program::{SourceProgramError, lower_program_with_demands},
    },
};
use kagari_sema::{db::SemanticDb, program::ProgramCheckError};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind, Severity},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_syntax::parser::parse;
use std::{borrow::Cow, sync::Arc};

pub const MAX_INPUT_BYTES: usize = 8 * 1024;

/// The furthest checked stage. A syntax rejection happens before lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Oversized,
    InvalidUtf8,
    SyntaxRejected,
    HirRejected,
    SemaRejected,
    AdmissionRejected,
    MirUnsupported,
    CompactUnsupported,
    Compact,
    ResourceLimit,
}

/// Entered frontend phase, emitted before it runs to preserve crash context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Input,
    Syntax,
    Hir,
    Sema,
    Admission,
    Mir,
    Compact,
    Verify,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Syntax => "syntax",
            Self::Hir => "hir",
            Self::Sema => "sema",
            Self::Admission => "admission",
            Self::Mir => "mir",
            Self::Compact => "compact",
            Self::Verify => "verify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    Valid,
    SyntaxError,
    TypeError,
    Raw,
}

/// A leading byte 0–2 selects a structured valid, malformed, or ill-typed program.
/// Other inputs are plain source bytes. A fresh database receives only this file.
pub fn check_input(data: &[u8]) -> Outcome {
    check_observed(data, |_| {})
}

/// Run the same oracle as libFuzzer and report each entered stage.
pub fn check_observed(data: &[u8], mut observe: impl FnMut(Stage)) -> Outcome {
    observe(Stage::Input);
    let (kind, source) = match decode(data) {
        Ok(input) => input,
        Err(reason) => return reason,
    };
    let outcome = compile(&source, kind, &mut observe);
    match kind {
        Input::Valid => assert_eq!(outcome, Outcome::Compact),
        Input::SyntaxError => assert_eq!(outcome, Outcome::SyntaxRejected),
        Input::TypeError => assert_eq!(outcome, Outcome::SemaRejected),
        Input::Raw => {}
    }
    outcome
}

/// Returns the exact source passed to the frontend for a replayable input.
pub fn materialize(data: &[u8]) -> Option<Cow<'_, str>> {
    decode(data).ok().map(|(_, source)| source)
}

fn decode(data: &[u8]) -> Result<(Input, Cow<'_, str>), Outcome> {
    if data.len() > MAX_INPUT_BYTES {
        return Err(Outcome::Oversized);
    }
    let input = match data {
        [mode @ 0..=2, rest @ ..] => {
            let kind = [Input::Valid, Input::SyntaxError, Input::TypeError][*mode as usize];
            let left = rest.first().copied().unwrap_or(0);
            let right = rest.get(1).copied().unwrap_or(0);
            let operator = ["+", "-", "*"][usize::from(rest.get(2).copied().unwrap_or(0) % 3)];
            let expression = if kind == Input::TypeError {
                "true".into()
            } else {
                format!("value {operator} {right}i32")
            };
            let close = if kind == Input::SyntaxError { "" } else { "}" };
            (
                kind,
                format!(
                    "const LEFT: i32 = {left};\n\npub fn witness(value: i32) -> i32 {{\n    {expression}\n{close}\n"
                )
                .into(),
            )
        }
        _ => {
            let Ok(source) = str::from_utf8(data) else {
                return Err(Outcome::InvalidUtf8);
            };
            (Input::Raw, source.into())
        }
    };
    Ok(input)
}

fn limit(diagnostic: &Diagnostic) -> bool {
    matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded { .. })
}

fn compile(text: &str, kind: Input, observe: &mut impl FnMut(Stage)) -> Outcome {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new("frontend.kgr", text));
    observe(Stage::Syntax);
    let parsed = parse(&file, Default::default(), &cancel).expect("frontend syntax: fresh token");
    if !parsed.diagnostics().is_empty() {
        if parsed.diagnostics().iter().any(limit) {
            return Outcome::ResourceLimit;
        }
        if kind == Input::SyntaxError {
            assert!(
                parsed
                    .diagnostics()
                    .iter()
                    .any(|item| item.kind == DiagnosticKind::ExpectedBlockEnd),
                "frontend syntax: missing expected block diagnostic"
            );
        }
        return Outcome::SyntaxRejected;
    }

    observe(Stage::Hir);
    let root = file.id();
    let snapshot = SemanticDb::new("/verification")
        .expect("absolute virtual root")
        .snapshot(SourceSnapshot::single_file(file), &cancel)
        .expect("frontend HIR: single in-memory source");
    let module = snapshot.module(root).expect("snapshot contains the root");
    let declarations = module.declaration_diagnostics();
    if declarations.iter().any(limit) {
        return Outcome::ResourceLimit;
    }
    if declarations
        .iter()
        .any(|item| item.severity == Severity::Error)
    {
        return Outcome::HirRejected;
    }
    observe(Stage::Sema);
    let checked =
        match snapshot.check_program(root, &cancel) {
            Ok(program) => program,
            Err(ProgramCheckError::Diagnostics(diagnostics)) => {
                if diagnostics.iter().any(|item| limit(&item.diagnostic)) {
                    return Outcome::ResourceLimit;
                }
                if kind == Input::TypeError {
                    assert!(diagnostics.iter().any(|item| matches!(
                    &item.diagnostic.kind,
                    DiagnosticKind::ReturnTypeMismatch { function_name, expected, found }
                        if function_name == "witness" && expected == "i32" && found == "bool"
                )), "frontend sema: missing expected return-type diagnostic");
                }
                return Outcome::SemaRejected;
            }
            Err(error) => panic!("frontend sema: {error:?}"),
        };
    observe(Stage::Admission);
    let input = match CheckedCompilation::from_program(&checked, &cancel) {
        Ok(input) => input,
        Err(AdmissionError::Cancelled) => panic!("frontend admission: fresh token cancelled"),
        Err(AdmissionError::Provenance(DefinitionReferenceError::LimitExceeded)) => {
            return Outcome::ResourceLimit;
        }
        Err(_) => return Outcome::AdmissionRejected,
    };
    observe(Stage::Mir);
    let mir = match lower_program_with_demands(&input, &Default::default(), None) {
        Ok(mir) => mir,
        Err(SourceProgramError::Lowering {
            error: MirLoweringError::ImplementationSearchLimitExceeded,
            ..
        }) => return Outcome::ResourceLimit,
        Err(SourceProgramError::Lowering {
            error: MirLoweringError::Diagnostic(diagnostic),
            ..
        }) if limit(&diagnostic) => return Outcome::ResourceLimit,
        Err(SourceProgramError::Lowering {
            error:
                MirLoweringError::UnsupportedExpr(_)
                | MirLoweringError::UnsupportedStatement(_)
                | MirLoweringError::MissingCollectionOperation { .. }
                | MirLoweringError::Diagnostic(_),
            ..
        }) => return Outcome::MirUnsupported,
        Err(error) => panic!("frontend MIR: {error:?}"),
    };
    observe(Stage::Compact);
    let compact = match emit(&mir, &cancel) {
        Ok(compact) => compact,
        Err(
            EmitError::Function {
                problem: FunctionError::Unsupported(_),
                ..
            }
            | EmitError::UnsupportedMetadata(_),
        ) => return Outcome::CompactUnsupported,
        Err(EmitError::Limit(_)) => return Outcome::ResourceLimit,
        Err(error) => panic!("frontend Compact emission: {error}"),
    };
    observe(Stage::Verify);
    VerifiedCompactProgram::new(compact, &cancel).expect("frontend Compact verification");
    Outcome::Compact
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::seed_inputs;
    use std::collections::BTreeMap;

    #[test]
    fn frontend_controls_reach_their_own_stages() {
        let mut expected = BTreeMap::from([
            ("valid-arithmetic", (Stage::Verify, Outcome::Compact)),
            (
                "missing-block-end",
                (Stage::Syntax, Outcome::SyntaxRejected),
            ),
            ("wrong-return-type", (Stage::Sema, Outcome::SemaRejected)),
            ("raw-conditional.kgr", (Stage::Verify, Outcome::Compact)),
        ]);
        for (name, input) in seed_inputs("frontend") {
            let mut stage = Stage::Input;
            let outcome = check_observed(&input, |current| stage = current);
            assert_ne!(stage, Stage::Input, "skipped frontend seed {name}");
            if let Some(expected) = expected.remove(name.as_str()) {
                assert_eq!((stage, outcome), expected, "{name}");
            }
        }
        assert!(
            expected.is_empty(),
            "missing frontend controls {expected:?}"
        );
        assert_eq!(check_input(b"\xff"), Outcome::InvalidUtf8);
        let oversized = vec![b' '; MAX_INPUT_BYTES + 1];
        assert_eq!(check_input(&oversized), Outcome::Oversized);
    }
}
