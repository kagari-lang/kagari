//! Check patterns against expected types and publish local binding types.
//! Tuple, literal, struct and enum patterns recurse through stored PatternIds;
//! name resolution supplies identities while this stage validates type compatibility.

use crate::{
    resolver::resolved::ResolvedName,
    typeck::{BodyTypeEnv, body::BodyChecker, queries::SemaQueries, scalar::ScalarValue},
    typed_imports::types::aliases::{CanonicalAlias, resolved_alias},
};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        expr::MatchArm,
        ids::{LocalId, PatternId},
        path::PathNames,
        pattern::{PatternBound, PatternKind, PatternList, PositionalPatterns},
    },
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use smallvec::SmallVec;
use std::{collections::BTreeMap, hash::Hash};

mod declarations;
mod diverging;
mod enums;

type Alternatives = SmallVec<[PatternId; 1]>;

// A slot is relative to one already checked parent, not to its payload type.
#[derive(PartialEq, Eq, Hash)]
enum Projection {
    Tuple(usize),
    Field(DefinitionId),
    Variant(usize, usize),
}

// Hashing is only for lookup. Neither generic recovery nor diagnostics
// should depend on the table's iteration order.
struct Groups<K> {
    indices: HashMap<K, usize>,
    entries: Vec<(Ty, Alternatives)>,
}

impl<K: Eq + Hash> Groups<K> {
    fn new() -> Self {
        Self {
            indices: HashMap::default(),
            entries: Vec::new(),
        }
    }

    fn push(&mut self, key: K, ty: &Ty, child: PatternId) {
        let index = *self.indices.entry(key).or_insert_with(|| {
            let index = self.entries.len();
            self.entries.push((ty.clone(), Alternatives::new()));
            index
        });
        self.entries[index].1.push(child);
    }
}

enum Children<'e> {
    Direct(Option<&'e mut BodyTypeEnv>),
    Shared(&'e mut Groups<Projection>, &'e mut Vec<PatternId>),
}

impl<'a> BodyChecker<'a> {
    fn pattern_alias(&self, path: PathNames<'_>) -> Option<&CanonicalAlias> {
        let name = self.declarations.resolve_type_path(path)?;
        resolved_alias(self.declarations, &name).map(|(_, alias)| alias)
    }

    pub(super) fn alias_pattern_matches(&self, path: PathNames<'_>, expected: &Ty) -> bool {
        self.pattern_alias(path).is_none_or(|alias| {
            alias.parameters.is_empty() && !self.conflicts(&alias.target, expected)
        })
    }

    pub(super) fn infer_match_arm_type(
        &mut self,
        arm: &MatchArm,
        scrutinee_ty: &Ty,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
        coerce: bool,
    ) -> (Ty, BodyTypeEnv) {
        let mut arm_env = env.clone();
        self.check_pattern(arm.pattern, scrutinee_ty, &mut arm_env);
        if let Some(guard) = arm.guard
            && self
                .check_condition_type(guard, "match guard", &mut arm_env)
                .is_err()
        {
            return (Ty::unknown(), arm_env);
        }
        let found = if coerce {
            self.infer_expr_with_coercion(arm.expr, &mut arm_env, expected)
        } else {
            self.infer_expr_type_expected(arm.expr, &mut arm_env, expected)
        };
        (found, arm_env)
    }

    pub(super) fn check_pattern(
        &mut self,
        pattern: PatternId,
        expected: &Ty,
        env: &mut BodyTypeEnv,
    ) {
        self.check_projection(&[pattern], expected, Some(env));
    }

    fn check_projection(
        &mut self,
        patterns: &[PatternId],
        expected: &Ty,
        mut env: Option<&mut BodyTypeEnv>,
    ) {
        let applied = expected
            .contains_projection()
            .then(|| self.semantic_type(expected));
        let expected = applied.as_ref().unwrap_or(expected);
        let context = self.projection_context(patterns, expected);
        let expected = context.as_ref().unwrap_or(expected);
        if let [pattern] = patterns
            && !matches!(
                self.lowered.module.pattern(*pattern).kind,
                PatternKind::Or(_)
            )
        {
            self.check_pattern_in_context(*pattern, expected, &mut Children::Direct(env));
            return;
        }

        // Decompose every branch once. Only corresponding children share a
        // context, even if a fixed parent exposes an uninhabited field.
        let mut groups = Groups::new();
        let mut bindings = Vec::new();
        for &pattern in patterns {
            self.check_pattern_in_context(
                pattern,
                expected,
                &mut Children::Shared(&mut groups, &mut bindings),
            );
        }
        for (ty, children) in groups.entries {
            self.check_projection(&children, &ty, None);
        }
        for pattern in bindings {
            if let PatternKind::Or(alternatives) = self.lowered.module.pattern(pattern).kind {
                self.check_alternative_bindings(
                    alternatives,
                    if patterns == [pattern] {
                        env.take()
                    } else {
                        None
                    },
                );
            }
        }
    }

    fn check_child(
        &mut self,
        children: &mut Children<'_>,
        projection: Projection,
        child: PatternId,
        ty: &Ty,
    ) {
        match children {
            Children::Direct(env) => self.check_projection(&[child], ty, env.as_deref_mut()),
            Children::Shared(groups, _) => groups.push(projection, ty, child),
        }
    }

    fn check_pattern_in_context(
        &mut self,
        pattern: PatternId,
        expected: &Ty,
        children: &mut Children<'_>,
    ) {
        let span = self.lowered.module.pattern_span(pattern);
        self.type_table
            .insert_pattern_type(pattern, expected.clone());
        match self.lowered.module.pattern(pattern).kind {
            PatternKind::Missing | PatternKind::Wildcard => {}
            PatternKind::Or(alternatives) => {
                for alternative in alternatives.iter() {
                    self.check_pattern_in_context(alternative, expected, children);
                }
                if let Children::Shared(_, bindings) = children {
                    bindings.push(pattern);
                }
            }
            PatternKind::Range { start, end, .. } => {
                let domain = if *expected == Ty::builtin(BuiltinType::Char) {
                    Ty::builtin(BuiltinType::Char)
                } else {
                    Ty::builtin(BuiltinType::I32)
                };
                if self.conflicts(expected, &domain) {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                            expected: self.declarations.display_type(expected),
                            found: "i32 or char range pattern".into(),
                        })
                        .with_span(span),
                    );
                }
                let start = self.resolve_pattern_bound(start, span);
                let end = self.resolve_pattern_bound(end, span);
                if let (Some(start), Some(end)) = (start, end) {
                    if start.ty() != domain || end.ty() != domain {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                                expected: format!(
                                    "{} bounds",
                                    self.declarations.display_type(&domain)
                                ),
                                found: "range bounds outside the scrutinee's scalar domain".into(),
                            })
                            .with_span(span),
                        );
                    } else {
                        self.type_table.insert_pattern_range(pattern, start, end);
                    }
                }
            }
            PatternKind::Name { local } if self.names.pattern_constructor(pattern).is_some() => {
                let name = self.lowered.module.nodes.local(local).name;
                self.check_constructor_pattern(
                    pattern,
                    PathNames::single(name),
                    PositionalPatterns::empty(pattern),
                    expected,
                    children,
                );
            }
            PatternKind::Name { local, .. } => {
                if let Children::Direct(Some(env)) = children {
                    env.locals.insert(local, expected.clone());
                }
                self.type_table.insert_local(local, expected.clone());
            }
            PatternKind::Literal(literal) => match ScalarValue::parse_expected(
                &literal.value,
                match expected.kind() {
                    TyKind::Builtin(ty) => Some(*ty),
                    _ => None,
                },
                literal.negative,
            ) {
                Ok(value) => {
                    if self.conflicts(&value.ty(), expected) {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                                expected: self.declarations.display_type(expected),
                                found: self.declarations.display_type(&value.ty()),
                            })
                            .with_span(span),
                        );
                    }
                    self.type_table.insert_pattern_scalar(pattern, value);
                }
                Err(reason) => self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidLiteral {
                        reason: reason.to_string(),
                    })
                    .with_span(span),
                ),
            },
            PatternKind::Tuple(elements) => {
                if elements.elements.is_empty() && *expected == Ty::builtin(BuiltinType::Unit) {
                    self.type_table.insert_pattern_slots(pattern, Vec::new());
                    return;
                }
                let TyKind::Tuple(types) = expected.kind() else {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                            expected: self.declarations.display_type(expected),
                            found: "tuple pattern".into(),
                        })
                        .with_span(span),
                    );
                    return;
                };
                let Some(slots) = elements.slots(types.len()) else {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                            expected: self.declarations.display_type(expected),
                            found: format!("tuple of {} elements", elements.elements.len()),
                        })
                        .with_span(span),
                    );
                    return;
                };
                let slots: Vec<_> = slots.collect();
                for (element, &slot) in elements.elements.iter().zip(&slots) {
                    self.check_child(children, Projection::Tuple(slot), element, &types[slot]);
                }
                self.type_table.insert_pattern_slots(pattern, slots);
            }
            PatternKind::Struct {
                path,
                fields,
                has_rest,
            } => {
                if matches!((expected).kind(), TyKind::Enum(_)) {
                    self.check_named_pattern(pattern, path, fields, has_rest, expected, children);
                    return;
                }
                let (TyKind::Struct(owner) | TyKind::ValueStruct(owner)) = expected.kind() else {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                            expected: self.declarations.display_type(expected),
                            found: format!("struct pattern `{path}`"),
                        })
                        .with_span(span),
                    );
                    return;
                };
                if self.resolve_struct_id(path).as_ref() != Some(&owner.declaration)
                    || !self.alias_pattern_matches(path, expected)
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                            expected: self.declarations.display_type(expected),
                            found: format!("struct pattern `{path}`"),
                        })
                        .with_span(span),
                    );
                    return;
                }
                let mut identities = Vec::new();
                let mut seen = HashSet::default();
                for field in fields.iter() {
                    // Syntax has already diagnosed an absent label.
                    if field.name.is_empty() {
                        continue;
                    }
                    if !seen.insert(field.name) {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                                expected: "distinct struct fields".into(),
                                found: format!("duplicate field `{}`", field.name),
                            })
                            .with_span(self.lowered.module.pattern_span(field.pattern)),
                        );
                        continue;
                    }
                    let Some(signature) = self.resolve_field(expected, field.name) else {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                                expected: self.declarations.display_type(expected),
                                found: format!("unknown field `{}`", field.name),
                            })
                            .with_span(self.lowered.module.pattern_span(field.pattern)),
                        );
                        continue;
                    };
                    self.check_child(
                        children,
                        Projection::Field(signature.id.clone()),
                        field.pattern,
                        &signature.ty,
                    );
                    identities.push(signature.id);
                }
                // A duplicate module can still resolve its local spellings
                // without owning an unambiguous shared signature.
                if !has_rest
                    && let Some(signature) = self.queries().struct_signature(&owner.declaration)
                {
                    let resolved_fields = identities.iter().cloned().collect::<HashSet<_>>();
                    let missing = signature
                        .fields
                        .iter()
                        .filter(|field| !resolved_fields.contains(&field.id))
                        .map(|field| format!("`{}`", field.name))
                        .collect::<Vec<_>>();
                    if !missing.is_empty() {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                                expected: format!("all fields of `{path}` or `..`"),
                                found: format!("missing fields: {}", missing.join(", ")),
                            })
                            .with_span(span),
                        );
                    }
                }
                self.type_table.insert_pattern_fields(pattern, identities);
            }
            PatternKind::EnumVariant { path, fields } => {
                self.check_constructor_pattern(pattern, path, fields, expected, children);
            }
        }
    }

    fn check_constructor_pattern(
        &mut self,
        pattern: PatternId,
        path: PathNames<'_>,
        fields: PositionalPatterns<'_>,
        expected: &Ty,
        children: &mut Children<'_>,
    ) {
        let Some(ResolvedName::UnitConstructor(declaration)) =
            self.names.pattern_constructor(pattern)
        else {
            self.check_enum_pattern(pattern, path, fields, expected, children);
            return;
        };
        // A bare path takes all arguments from the scrutinee, not a Type namesake.
        let (expected, found) = if !fields.is_bare() {
            (
                format!("unit struct pattern `{path}`"),
                format!("positional pattern for unit struct `{path}`"),
            )
        } else if matches!(expected.kind(), TyKind::Struct(owner) | TyKind::ValueStruct(owner)
            if &owner.declaration == declaration)
        {
            self.type_table.insert_pattern_fields(pattern, vec![]);
            return;
        } else {
            (
                self.declarations.display_type(expected),
                format!("unit struct pattern `{path}`"),
            )
        };
        self.diagnostics.push(
            Diagnostic::error(DiagnosticKind::PatternTypeMismatch { expected, found })
                .with_span(self.lowered.module.pattern_span(pattern)),
        );
    }

    fn check_alternative_bindings(
        &mut self,
        alternatives: PatternList<'_>,
        mut env: Option<&mut BodyTypeEnv>,
    ) {
        let mut canonical = None;
        for alternative in alternatives.iter() {
            let (binding_ids, duplicate) = self.pattern_binding_ids(alternative);
            let names = binding_ids
                .into_iter()
                .filter_map(|(name, local)| {
                    let ty = self.type_table.local_type(local)?;
                    if let Some(env) = env.as_deref_mut() {
                        env.locals.insert(local, ty.clone());
                    }
                    Some((name, ty))
                })
                .collect::<BTreeMap<_, _>>();
            env = None;
            if duplicate {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                        expected: "each name bound once per alternative".into(),
                        found: format!("bindings {names:?}"),
                    })
                    .with_span(self.lowered.module.pattern_span(alternative)),
                );
            }
            if let Some(first) = &canonical
                && first != &names
            {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                        expected: "the same bindings in every alternative".into(),
                        found: format!("bindings {names:?}"),
                    })
                    .with_span(self.lowered.module.pattern_span(alternative)),
                );
            }
            canonical.get_or_insert(names);
        }
    }

    fn pattern_binding_ids(&self, pattern: PatternId) -> (HashMap<String, LocalId>, bool) {
        let mut names = HashMap::default();
        let mut duplicate = false;
        let nodes = &self.lowered.module.nodes;
        let _: Result<(), ()> = nodes.visit_pattern_names(pattern, &mut |pattern, local| {
            if self.names.pattern_constructor(pattern).is_none() {
                let name = nodes.local(local).name;
                if names.contains_key(name) {
                    duplicate = true;
                } else {
                    names.insert(name.to_owned(), local);
                }
            }
            Ok(())
        });
        (names, duplicate)
    }

    pub(super) fn resolve_pattern_bound(
        &mut self,
        bound: PatternBound<'_>,
        span: Span,
    ) -> Option<ScalarValue> {
        let value = match bound {
            PatternBound::Literal(literal) => {
                ScalarValue::parse_expected(&literal.value, None, literal.negative).ok()
            }
            PatternBound::Path(path) => self
                .names
                .pattern_bound_const(path)
                .and_then(|id| self.queries().local_constant(id).cloned()),
            PatternBound::NonPlainPath(_) | PatternBound::Missing => None,
        };
        if value.is_none() {
            let (found, span) = match bound {
                PatternBound::Path(path) => (format!("Path(\"{path}\")"), span),
                PatternBound::Missing => ("Path(\"<missing>\")".into(), span),
                PatternBound::Literal(_) => (format!("{bound:?}"), span),
                PatternBound::NonPlainPath(id) => {
                    let span = self.lowered.module.expr_span(id);
                    let path = &self.lowered.source.text()[span.start..span.end];
                    (format!("Path(\"{path}\")"), span)
                }
            };
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                    expected: "scalar constant range bound".into(),
                    found,
                })
                .with_span(span),
            );
        }
        value
    }
}
