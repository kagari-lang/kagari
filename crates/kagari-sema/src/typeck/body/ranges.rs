//! Range syntax selects a checked Core value declaration, not a visible name.

use crate::{
    typeck::{BodyTypeEnv, body::BodyChecker, queries::SemaQueries, table::ResolvedStructInit},
    types::TyExt,
};
use kagari_hir::hir::{expr::ExprKind, ids::ExprId};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::binding,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

impl BodyChecker<'_> {
    pub(super) fn infer_range(
        &mut self,
        site: ExprId,
        start: Option<ExprId>,
        end: Option<ExprId>,
        inclusive: bool,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let kind = RangeKind::from_parts(start.is_some(), end.is_some(), inclusive)
            .expect("a missing inclusive end has its own HIR slot");
        let owner = binding::range_declaration(kind);
        let operands = start.into_iter().chain(end);
        let Some(structure) = self.queries().struct_signature(&owner) else {
            for operand in operands {
                self.infer_expr_type(operand, env);
            }
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                    struct_name: format!("core::ops::{}", kind.name()),
                    reason: "required Core range declaration is missing".into(),
                })
                .with_span(self.lowered.module.expr_span(site)),
            );
            return Ty::error();
        };
        let target = match expected.map(Ty::kind) {
            Some(TyKind::ValueStruct(ty)) if ty.declaration == owner => ty.single_argument(),
            _ => None,
        }
        .filter(|ty| !matches!(ty.kind(), TyKind::Infer(_) | TyKind::Unknown))
        .map(|ty| {
            // A hole inside e.g. `Range<(_, u8)>` must not become a target
            // for the second operand while checking the first one. Bind the
            // outer holes only once the completed range has a consistent T.
            if ty.has_infer() {
                ty.substitute_once(|part| matches!(part.kind(), TyKind::Infer(_)).then(Ty::unknown))
            } else {
                ty.clone()
            }
        });
        // Feed the same external context to both sides. Equating the completed
        // values lets later solver rounds refine literals and nested constructors
        // in either direction without turning a sibling into a boxing target.
        let mut element = target.clone();
        let target = target.as_ref();
        let mut invalid = false;
        for (operand, field) in operands.zip(&structure.fields) {
            invalid |= matches!(self.lowered.module.expr(operand).kind, ExprKind::Missing);
            let source = self.infer_expr_type_expected(operand, env, target);
            if !self.operand_completes(operand, &source) {
                continue;
            }
            // A context-dependent operand can fail lookup before its sibling
            // supplies the result type. Only the solver can revisit that lookup.
            if self.is_direct()
                && target.is_none()
                && start.is_some()
                && end.is_some()
                && source.is_unresolved()
            {
                self.require_inference();
                return Ty::unknown();
            }
            let actual = self.apply_interface_coercion(operand, source, target, env);
            if let Some(ty) = &mut element {
                self.constrain_types(ty, &actual);
                if self.conflicts(ty, &actual) {
                    invalid = true;
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::AssignmentTypeMismatch {
                            expected: self.declarations.display_type(ty),
                            found: self.declarations.display_type(&actual),
                        })
                        .with_span(self.value_span(operand))
                        .with_member(field.id.clone()),
                    );
                }
                ty.recover_from(&actual);
            } else {
                element = Some(actual);
            }
        }
        // A conflicting pair cannot supply an enclosing inference hole: doing
        // so would authorize a conversion on the next round based on one side.
        if invalid {
            return Ty::error();
        }
        self.type_table.insert_struct_init(
            site,
            ResolvedStructInit {
                structure: owner.clone(),
                fields: structure
                    .fields
                    .iter()
                    .map(|field| Some(field.id.clone()))
                    .collect(),
                base_fields: Vec::new(),
            },
        );
        if element.is_none() && kind != RangeKind::Full {
            return Ty::builtin(BuiltinType::Never);
        }
        Ty::script_struct(
            NominalTy {
                declaration: owner,
                arguments: element.into_iter().collect(),
                associated_types: Default::default(),
            },
            true,
        )
    }
}
