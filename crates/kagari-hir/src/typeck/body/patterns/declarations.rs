//! Declaration-only duplicate-name, writeability and irrefutability checks.

use crate::{
    collections::HashSet,
    hir::{ids::PatternId, writeability::Writeability},
    typeck::{BodyTypeEnv, body::BodyChecker},
    types::TypeId,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};

impl BodyChecker<'_> {
    pub(in crate::typeck::body) fn check_declaration_pattern(
        &mut self,
        pattern: PatternId,
        expected: &TypeId,
        writeability: Writeability,
        require_irrefutable: bool,
        env: &mut BodyTypeEnv,
    ) {
        self.check_pattern(pattern, expected, env);
        if require_irrefutable
            && !self
                .names
                .pattern_is_irrefutable(&self.lowered.module.nodes, pattern)
        {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                    expected: "irrefutable declaration pattern".into(),
                    found: "refutable pattern".into(),
                })
                .with_span(self.lowered.module.pattern_span(pattern)),
            );
        }
        let mut names = HashSet::default();
        let _: Result<(), ()> =
            self.lowered
                .module
                .nodes
                .try_for_each_pattern_binding(pattern, |local, name| {
                    // Bare constructor patterns have a syntax local but introduce no binding.
                    if !env.locals.contains_key(&local) {
                        return Ok(());
                    }
                    if !names.insert(name) {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                                expected: "each name bound once in a declaration".into(),
                                found: format!("duplicate binding `{name}`"),
                            })
                            .with_span(self.lowered.module.local_span(local)),
                        );
                    }
                    env.local_writeability.insert(local, writeability);
                    Ok(())
                });
    }
}
