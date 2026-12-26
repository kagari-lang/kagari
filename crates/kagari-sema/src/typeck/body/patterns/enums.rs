//! Check enum pattern ownership, generic arguments and payload bindings.
//! Uses the resolved variant and expected enum type to assign child pattern types.

use crate::{
    aggregates::VariantSignature,
    declarations::DeclarationId,
    typeck::{BodyTypeEnv, body::BodyChecker, queries::SemaQueries},
    types::TyExt,
};
use kagari_hir::hir::{
    ids::PatternId,
    path::PathNames,
    pattern::{PatternFields, PositionalPatterns},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{Ty, TyKind};

impl BodyChecker<'_> {
    pub(super) fn pattern_variant_signature(
        &self,
        pattern: PatternId,
        path: PathNames<'_>,
    ) -> Option<&VariantSignature> {
        let imported = self
            .names
            .lexical
            .pattern_variants
            .get(&pattern)
            .and_then(|name| self.declarations.resolved_variant(name))
            .and_then(|declaration| match &declaration.id {
                DeclarationId::Definition(id) => self.queries().variant(id),
                _ => None,
            });
        imported.or_else(|| {
            let (owner, name) = path.owner_and_member()?;
            let owner = self.resolve_enum_id(owner)?;
            self.queries()
                .enum_signature(&owner)?
                .variants
                .iter()
                .find(|variant| variant.name == name)
        })
    }

    pub(super) fn check_named_pattern(
        &mut self,
        pattern: PatternId,
        path: PathNames<'_>,
        fields: PatternFields<'_>,
        rest: bool,
        expected: &Ty,
        env: &mut BodyTypeEnv,
    ) {
        let mut selected = None;
        let checked = (|| {
            let variant = self
                .pattern_variant_signature(pattern, path)
                .ok_or_else(|| format!("unknown variant `{path}`"))?;
            let TyKind::Enum(owner) = expected.kind() else {
                return Err(format!("expected enum for `{path}`"));
            };
            if owner.declaration != variant.owner
                || path
                    .owner_and_member()
                    .is_some_and(|(p, _)| !self.alias_pattern_matches(p, expected))
            {
                return Err(format!("wrong enum owner for `{path}`"));
            }
            // The owner is known independently of the mapping from written
            // fields to payload slots. Only a complete mapping can cover an arm.
            selected = variant.shape.labels().map(|_| variant.id.clone());
            let slots = variant.named_slots(fields.iter().map(|f| f.name), rest)?;
            let enumeration = self
                .queries()
                .enum_signature(&owner.declaration)
                .expect("checked enum owner");
            let substitution = enumeration
                .generic_params
                .iter()
                .cloned()
                .zip(owner.arguments.iter().cloned())
                .collect();
            let types: Vec<_> = slots
                .iter()
                .map(|&slot| variant.payload[slot].substitute(&substitution))
                .collect();
            Ok((slots, types))
        })();
        if let Some(variant) = selected {
            self.type_table.insert_pattern_variant(pattern, variant);
        }
        match checked {
            Ok((slots, types)) => {
                self.type_table.insert_pattern_slots(pattern, slots);
                for (field, ty) in fields.iter().zip(types) {
                    self.check_pattern(field.pattern, &ty, env);
                }
            }
            Err(reason) => self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                    expected: self.declarations.display_type(expected),
                    found: reason,
                })
                .with_span(self.lowered.module.pattern_span(pattern)),
            ),
        }
    }

    pub(super) fn check_enum_pattern(
        &mut self,
        pattern: PatternId,
        path: PathNames<'_>,
        fields: PositionalPatterns<'_>,
        expected: &Ty,
        env: &mut BodyTypeEnv,
    ) {
        let variant = self
            .pattern_variant_signature(pattern, path)
            .filter(|v| v.shape.labels().is_none())
            .cloned();
        let span = self.lowered.module.pattern_span(pattern);
        let mismatch = || {
            Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                expected: self.declarations.display_type(expected),
                found: format!("enum variant `{path}`"),
            })
            .with_span(span)
        };
        if path
            .owner_and_member()
            .is_some_and(|(owner, _)| !self.alias_pattern_matches(owner, expected))
        {
            self.diagnostics.push(mismatch());
            return;
        }
        let Some(variant) = variant else {
            self.diagnostics.push(mismatch());
            return;
        };
        let enumeration = self
            .queries()
            .enum_signature(&variant.owner)
            .expect("checked variant owner");
        let arguments = match expected.kind() {
            TyKind::Enum(nominal) if nominal.declaration == variant.owner => &nominal.arguments,
            _ => {
                self.diagnostics.push(mismatch());
                return;
            }
        };
        if arguments.len() != enumeration.generic_params.len() {
            self.diagnostics.push(mismatch());
            return;
        }
        self.type_table.insert_pattern_variant(pattern, variant.id);
        let Some(slots) = fields.slots(variant.payload.len()) else {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                    expected: format!("{} payload fields", variant.payload.len()),
                    found: format!("{} payload fields", fields.elements.len()),
                })
                .with_span(span),
            );
            return;
        };
        let substitution = enumeration
            .generic_params
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let slots: Vec<_> = slots.collect();
        for (field, &slot) in fields.elements.iter().zip(&slots) {
            self.check_pattern(field, &variant.payload[slot].substitute(&substitution), env);
        }
        self.type_table.insert_pattern_slots(pattern, slots);
    }
}
