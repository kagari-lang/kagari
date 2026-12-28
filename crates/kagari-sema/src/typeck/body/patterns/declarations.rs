//! Declaration-only duplicate-name, writeability and irrefutability checks.

use crate::{
    resolver::resolved::ResolvedName,
    typeck::{BodyTypeEnv, body::BodyChecker},
};
use kagari_hir::{
    collections::HashSet,
    hir::{ids::PatternId, pattern::PatternKind, writeability::Writeability},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::Ty;

impl BodyChecker<'_> {
    pub(in crate::typeck::body) fn check_irrefutable_pattern(
        &mut self,
        pattern: PatternId,
        ty: &Ty,
        env: &mut BodyTypeEnv,
        expected: &str,
    ) {
        let before = self.diagnostics.len();
        self.check_pattern(pattern, ty, env);
        if self.diagnostics.len() != before {
            return;
        }
        let module = &self.lowered.module;
        if !self.names.pattern_is_irrefutable(&module.nodes, pattern) {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                    expected: expected.into(),
                    found: "refutable pattern".into(),
                })
                .with_span(module.pattern_span(pattern)),
            );
        } else if !self.mode.is_solving() {
            self.require_explicit_units(pattern);
        }
    }

    // Unlike a canonical binding walk, check every alternative, including
    // those after a wildcard that already proves irrefutability.
    fn require_explicit_units(&mut self, pattern: PatternId) {
        let module = &self.lowered.module;
        match module.pattern(pattern).kind {
            PatternKind::Name { local } => {
                if let Some(ResolvedName::UnitConstructor(id)) =
                    self.names.pattern_constructor(pattern)
                {
                    let name = module.nodes.local(local).name;
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                            expected: "a fresh binding name, `_` or a qualified constructor path"
                                .into(),
                            found: format!("unit constructor `{name}` introduces no binding"),
                        })
                        .with_span(module.local_span(local))
                        .with_member(id.clone()),
                    );
                }
            }
            PatternKind::Tuple(fields) | PatternKind::EnumVariant { fields, .. } => {
                for child in fields.elements.iter() {
                    self.require_explicit_units(child);
                }
            }
            PatternKind::Struct { fields, .. } => {
                for field in fields.iter() {
                    self.require_explicit_units(field.pattern);
                }
            }
            PatternKind::Or(alternatives) => {
                for child in alternatives.iter() {
                    self.require_explicit_units(child);
                }
            }
            _ => {}
        }
    }

    pub(in crate::typeck::body) fn check_declaration_pattern(
        &mut self,
        pattern: PatternId,
        expected: &Ty,
        writeability: Writeability,
        require_irrefutable: bool,
        env: &mut BodyTypeEnv,
    ) {
        if require_irrefutable {
            self.check_irrefutable_pattern(
                pattern,
                expected,
                env,
                "irrefutable declaration pattern",
            );
        } else {
            self.check_pattern(pattern, expected, env);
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
