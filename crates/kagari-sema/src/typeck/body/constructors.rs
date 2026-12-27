//! Check struct fields and enum payload applications against aggregate declarations.
//! Records selected constructor/field identities and instantiated result types;
//! missing, duplicate and incompatible inputs remain source diagnostics.

use crate::{
    aggregates::StructSignature,
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, solving::inference_hint},
        completion, generic_match,
        queries::SemaQueries,
        table::{ResolvedEnumConstructor, ResolvedStructInit},
    },
    typed_imports::types::aliases::resolved_alias,
    types::{TyExt, TypeSubstitution},
};
use kagari_hir::{
    collections::HashMap,
    hir::{
        expr::{ExprKind, ExprPath, FieldInits},
        ids::ExprId,
        path::PathNames,
        ty::TypeKind,
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::borrow::Cow;
use {
    kagari_base::identity::{DefinitionKind, definition::DefinitionId},
    kagari_source::diagnostic::{Diagnostic, DiagnosticKind},
};

struct StructInit<'a> {
    signature: &'a StructSignature,
    path: PathNames<'a>,
    /// Only braced initializers have a field list, even when empty.
    fields: Option<FieldInits<'a>>,
    base: Option<ExprId>,
}

fn provider_struct_kind(ty: &Ty) -> Option<DefinitionKind> {
    match ty.kind() {
        TyKind::Host(_) => Some(DefinitionKind::HostType),
        TyKind::NativeObject(_) | TyKind::Builtin(BuiltinType::String) => {
            Some(DefinitionKind::NativeType)
        }
        _ => None,
    }
}

impl<'a> BodyChecker<'a> {
    pub(super) fn enum_member(&self, expr: ExprId) -> Option<(DefinitionId, String)> {
        if let Some(variant) = self
            .names
            .expr_resolution(expr)
            .and_then(|name| self.declarations.resolved_variant(&name))
        {
            let DeclarationId::Definition(id) = &variant.id else {
                return None;
            };
            let variant = self.queries().variant(id)?;
            return Some((variant.owner.clone(), variant.name.clone()));
        }
        let member = self.names.qualified_member(expr)?;
        if let Some((_, alias)) = resolved_alias(self.declarations, &member.owner) {
            return match alias.target.kind() {
                TyKind::Enum(ty) => Some((ty.declaration.clone(), member.name.clone())),
                _ => None,
            };
        }
        if let ResolvedName::Enum(id) = member.owner {
            return self
                .declarations
                .definition(ResolvedName::Enum(id))
                .map(|owner| (owner.clone(), member.name.clone()));
        }
        let imported = self.declarations.imported_types().resolved(&member.owner)?;
        let DeclarationId::Definition(id) = &imported.declaration.id else {
            return None;
        };
        (id.kind() == Some(DefinitionKind::Enum)).then(|| (id.clone(), member.name.clone()))
    }

    pub(super) fn infer_enum_constructor(
        &mut self,
        expression: ExprId,
        callee: ExprId,
        args: impl Iterator<Item = ExprId>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        let explicit = match &self.lowered.module.expr(callee).kind {
            ExprKind::Name { path } => {
                let ty = path.explicit_type();
                if ty.is_some()
                    && (self.named_function_target(callee).is_some()
                        || matches!(
                            self.names.expr_resolution(callee),
                            Some(ResolvedName::UnitConstructor(_))
                        ))
                {
                    return None;
                }
                // A terminal `::<...>` applies a Value, not an enum owner.
                // Check its arguments for recovery without recording a spurious
                // Type reference to a same-spelled record or alias.
                if let ExprPath::Applied {
                    application,
                    member: None,
                } = path
                {
                    let module = &self.lowered.module;
                    if let TypeKind::Generic { arguments, .. } = module.type_ref(*application).kind
                    {
                        for argument in arguments.positional() {
                            self.annotation(argument);
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidValueTarget {
                            name: path.names(&module.nodes).to_string(),
                        })
                        .with_span(module.expr_span(callee)),
                    );
                    self.infer_call_args(args, env);
                    return Some(Ty::error());
                }
                ty.map(|ty| self.annotation(ty))
            }
            ExprKind::StructInit { path, .. } => {
                path.constructor_application().map(|ty| self.annotation(ty))
            }
            _ => None,
        };
        let (enumeration, member) = match self.enum_member(callee) {
            Some(owner) => owner,
            None if explicit.is_some() => {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidValueTarget {
                        name: "explicit enum constructor".into(),
                    })
                    .with_span(self.lowered.module.expr_span(callee)),
                );
                self.infer_call_args(args, env);
                return Some(Ty::error());
            }
            None => return None,
        };
        let alias = self
            .names
            .qualified_member(callee)
            .and_then(|member| resolved_alias(self.declarations, &member.owner))
            .map(|(_, alias)| alias);
        if alias.is_some_and(|alias| !alias.parameters.is_empty()) && explicit.is_none() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidValueTarget {
                    name: "generic alias constructors require explicit type arguments".into(),
                })
                .with_span(self.lowered.module.expr_span(callee)),
            );
            self.infer_call_args(args, env);
            return Some(Ty::error());
        }
        let expected = explicit
            .as_ref()
            .or_else(|| alias.map(|alias| &alias.target))
            .or(expected);
        let Some(signature) = self.queries().enum_signature(&enumeration) else {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidValueTarget { name: member })
                    .with_span(self.lowered.module.expr_span(callee)),
            );
            self.infer_call_args(args, env);
            return Some(Ty::error());
        };
        let variant = signature
            .variants
            .iter()
            .find(|variant| variant.name == member)
            .cloned();
        let name = format!("{}::{}", signature.declaration.name, member);
        let generic_params = signature.generic_params.clone();
        let application = expected.and_then(|ty| match ty.kind() {
            TyKind::Enum(owner)
                if owner.declaration == enumeration
                    && owner.arguments.len() == generic_params.len() =>
            {
                Some((ty, &owner.arguments))
            }
            _ => None,
        });
        let braced = match self.lowered.module.expr(expression).kind {
            ExprKind::StructInit { fields, .. } => Some(fields),
            _ => None,
        };
        let field_slots = if let (Some(fields), Some(variant)) = (braced, &variant) {
            match variant.named_slots(fields.iter().map(|f| f.name), false) {
                Ok(slots) => Some(slots),
                Err(reason) => {
                    if variant.shape.labels().is_some() {
                        self.type_table.insert_incomplete_variant(
                            expression,
                            variant.id.clone(),
                            application.map(|(ty, _)| ty.clone()),
                        );
                    }
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                            struct_name: name,
                            reason,
                        })
                        .with_span(self.lowered.module.expr_span(expression)),
                    );
                    self.infer_call_args(args, env);
                    return Some(Ty::error());
                }
            }
        } else {
            None
        };
        let parameters: Cow<'_, [Ty]> = match (&variant, &field_slots) {
            (Some(v), Some(slots)) => {
                Cow::Owned(slots.iter().map(|&i| v.payload[i].clone()).collect())
            }
            (Some(v), None) => Cow::Borrowed(&v.payload),
            _ => Cow::Borrowed(&[]),
        };
        let target = ResolvedEnumConstructor {
            field_slots,
            enumeration: enumeration.clone(),
            variant: variant.as_ref().map(|variant| variant.id.clone()),
        };
        if callee != expression {
            self.type_table
                .insert_enum_constructor(callee, target.clone());
        }
        self.type_table.insert_enum_constructor(expression, target);
        // Every argument is checked once, even when the variant is absent or its
        // signature is erroneous. Known target facts survive argument failures.
        let mut substitution = TypeSubstitution::default();
        if let Some((_, arguments)) = application {
            substitution.extend(
                generic_params
                    .iter()
                    .cloned()
                    .zip(arguments.iter().cloned()),
            );
        }
        // Alias arguments belong to the owner application, not the target
        // enum's binders. A second turbofish must not override fixed/reordered
        // arguments already supplied by that application.
        if alias.is_none() {
            self.seed_explicit_arguments(callee, &generic_params, &mut substitution);
        }
        let actual = self.infer_generic_args(
            args,
            parameters.iter().cloned(),
            &generic_params,
            &mut substitution,
            env,
        );
        if self.interrupted() {
            return Some(Ty::unknown());
        }
        let Ok(completes) = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            expression,
            self.cancel,
        ) else {
            return Some(Ty::unknown());
        };
        let Some(arguments) = self.finish_inferred_arguments(
            &mut substitution,
            &generic_params,
            &name,
            callee,
            !completes,
        ) else {
            return Some(Ty::unknown());
        };
        let result = Ty::enumeration(NominalTy {
            associated_types: Default::default(),
            declaration: enumeration,
            arguments,
        });
        self.type_table.insert_expr(callee, result.clone());
        env.exprs.insert(callee, result.clone());
        if let Some(variant) = &variant {
            if braced.is_none() && variant.shape.labels().is_some() {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                        type_name: format!("{name} (named variant; use braces)"),
                    })
                    .with_span(self.lowered.module.expr_span(expression)),
                );
            } else if variant.payload.is_empty() && expression != callee {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                        type_name: format!("{name} (unit variant; omit parentheses)"),
                    })
                    .with_span(self.lowered.module.expr_span(expression)),
                );
            }
            if actual.len() != variant.payload.len() {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CallArityMismatch {
                        function_name: name.clone(),
                        expected: variant.payload.len(),
                        found: actual.len(),
                    })
                    .with_span(self.lowered.module.expr_span(callee)),
                );
            }
            for (index, expected) in parameters.iter().enumerate() {
                if self.interrupted() {
                    return Some(Ty::unknown());
                }
                let expected = self.semantic_type(&expected.substitute(&substitution));
                self.check_arg_type(
                    &name,
                    &format!("payload[{index}]"),
                    &expected,
                    actual.get(index),
                    None,
                );
            }
        } else {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::UnknownName { name })
                    .with_span(self.lowered.module.expr_span(callee)),
            );
        }
        Some(result)
    }

    fn invalid_struct_initializer_reason(
        &self,
        path: PathNames<'_>,
        explicit: Option<&Ty>,
    ) -> &'static str {
        let kind = explicit.and_then(provider_struct_kind).or_else(|| {
            let resolved = self.declarations.resolve_type_path(path)?;
            if let Some((_, alias)) = resolved_alias(self.declarations, &resolved) {
                return provider_struct_kind(&alias.target);
            }
            self.declarations
                .definition(resolved.clone())
                .or_else(|| {
                    let imported = self.declarations.imported_types().resolved(&resolved)?;
                    match &imported.declaration.id {
                        DeclarationId::Definition(id) => Some(id),
                        _ => None,
                    }
                })
                .and_then(DefinitionId::kind)
        });
        match kind {
            Some(DefinitionKind::NativeType) => {
                "a `native struct` cannot be constructed with a struct literal"
            }
            Some(DefinitionKind::HostType) => {
                "a `host struct` cannot be constructed with a struct literal"
            }
            _ => "unknown struct",
        }
    }

    pub(super) fn infer_unit_constructor(
        &mut self,
        id: DefinitionId,
        path: ExprPath<'_>,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let path = path.names(&self.lowered.module.nodes);
        let Some(signature) = self.queries().struct_signature(&id) else {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidValueTarget {
                    name: path.to_string(),
                })
                .with_span(self.lowered.module.expr_span(expr_id)),
            );
            return Ty::error();
        };
        self.check_struct_init(
            StructInit {
                signature,
                path,
                fields: None,
                base: None,
            },
            expr_id,
            env,
            expected,
        )
    }

    pub(super) fn infer_struct_init_type(
        &mut self,
        path: ExprPath<'_>,
        fields: FieldInits<'_>,
        base: Option<ExprId>,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let explicit = path.constructor_application().map(|ty| self.annotation(ty));
        let path = path.names(&self.lowered.module.nodes);
        let Some(struct_def) = self
            .resolve_struct_id(path)
            .and_then(|id| self.queries().struct_signature(&id))
        else {
            for field in fields.iter() {
                self.infer_expr_type(field.value, env);
            }
            if let Some(base) = base {
                self.infer_expr_type(base, env);
            }
            let reason = self.invalid_struct_initializer_reason(path, explicit.as_ref());
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                    struct_name: path.to_string(),
                    reason: reason.to_owned(),
                })
                .with_span(self.lowered.module.expr_span(expr_id)),
            );
            return Ty::error();
        };

        let alias = self
            .declarations
            .resolve_type_path(path)
            .and_then(|name| resolved_alias(self.declarations, &name))
            .map(|(_, alias)| alias);
        if alias.is_some_and(|alias| !alias.parameters.is_empty()) && explicit.is_none() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                    struct_name: path.to_string(),
                    reason: "generic alias constructors require explicit type arguments".into(),
                })
                .with_span(self.lowered.module.expr_span(expr_id)),
            );
            for field in fields.iter() {
                self.infer_expr_type(field.value, env);
            }
            if let Some(base) = base {
                self.infer_expr_type(base, env);
            }
            return Ty::error();
        }
        let expected = explicit
            .as_ref()
            .or_else(|| alias.map(|alias| &alias.target).or(expected));
        self.check_struct_init(
            StructInit {
                signature: struct_def,
                path,
                fields: Some(fields),
                base,
            },
            expr_id,
            env,
            expected,
        )
    }

    fn check_struct_init(
        &mut self,
        init: StructInit<'_>,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let StructInit {
            signature: struct_def,
            path,
            fields,
            base,
        } = init;
        let mut substitution = TypeSubstitution::default();
        let context = match expected.map(Ty::kind) {
            Some(TyKind::Struct(nominal) | TyKind::ValueStruct(nominal))
                if nominal.declaration == struct_def.id
                    && nominal.arguments.len() == struct_def.generic_params.len() =>
            {
                Some(nominal)
            }
            _ => None,
        };
        // A later pass sees solved holes as concrete types, even for a
        // whole-type `_`. Keep only the externally supplied conversion sites.
        if fields.is_some()
            && base.is_none()
            && !struct_def.generic_params.is_empty()
            && let Some(ty) = expected.filter(|ty| ty.has_infer())
            && (context.is_some() || matches!(ty.kind(), TyKind::Infer(_)))
        {
            self.struct_targets
                .entry(expr_id)
                .or_insert_with(|| ty.clone());
        }
        let parameters = &struct_def.generic_params;
        let mut fully_supplied = false;
        if fields.is_none()
            && let Some(arguments) = self.checked_explicit_arguments(expr_id, None)
        {
            if arguments.is_empty() || arguments.len() != parameters.len() {
                let reason = format!(
                    "expected {} type arguments, found {}",
                    parameters.len(),
                    arguments.len()
                );
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                        struct_name: path.to_string(),
                        reason,
                    })
                    .with_span(self.lowered.module.expr_span(expr_id)),
                );
                return Ty::error();
            }
            // Written holes have their own inference slots. A second set of
            // slots could replace a bad explicit type with the expected type.
            fully_supplied = true;
            substitution.extend(parameters.iter().cloned().zip(arguments.iter().cloned()));
        } else if let Some(nominal) = context {
            substitution.extend(
                parameters
                    .iter()
                    .cloned()
                    .zip(nominal.arguments.iter().cloned()),
            );
        }
        // A typed base can refine the context of an earlier field on the next
        // solver round. Direct cannot revisit fields once that context is known.
        if base.is_some()
            && self.is_direct()
            && struct_def
                .generic_params
                .iter()
                .any(|parameter| substitution.get(parameter).is_none_or(Ty::is_unresolved))
        {
            self.require_inference();
            return Ty::unknown();
        }
        if base.is_some() && self.mode.uses_inference() {
            for (index, parameter) in struct_def.generic_params.iter().enumerate() {
                let variable = self.inference_variable(expr_id, index + 1024);
                if let Some(seeded) = substitution.get(parameter) {
                    self.constrain_types(&variable, seeded);
                }
                substitution.entry(parameter.identity()).or_insert(variable);
            }
        }
        // Index the written names, preserving the first occurrence for
        // duplicate diagnostics and the source order for inference.
        let field_count = fields.map_or(0, FieldInits::len);
        let fields = || fields.into_iter().flat_map(FieldInits::iter);
        let mut explicit = HashMap::default();
        for (index, field) in fields().enumerate() {
            if self.interrupted() {
                return Ty::unknown();
            }
            explicit.entry(field.name).or_insert((index, None));
        }
        for member in &struct_def.fields {
            if self.interrupted() {
                return Ty::unknown();
            }
            if let Some((_, target @ None)) = explicit.get_mut(member.name.as_str())
                && member
                    .visibility
                    .allows(member.owner.module(), self.lowered.source.module_identity())
            {
                *target = Some(member);
            }
        }
        let mut field_tys = Vec::with_capacity(field_count);
        let mut completes = true;
        for field in fields() {
            if self.interrupted() {
                return Ty::unknown();
            }
            let parameter = explicit[field.name].1;
            let expected = parameter.map(|member| {
                let ty = self.inference.deep_resolve(
                    &member
                        .ty
                        .argument_context(&substitution, &struct_def.generic_params),
                );
                let ty = self.semantic_type(&ty);
                if base.is_none()
                    && ty.contains_interface()
                    && let TyKind::Parameter(parameter) = member.ty.kind()
                {
                    return self.struct_field_hint(expr_id, context, parameter.position, ty);
                }
                ty
            });
            let actual = self.infer_expr_with_coercion(field.value, env, expected.as_ref());
            let Ok(field_completes) = completion::expr_can_complete(
                &self.lowered.module,
                self.names,
                self.type_table,
                field.value,
                self.cancel,
            ) else {
                return Ty::unknown();
            };
            completes &= field_completes;
            // A later field can resolve an earlier contextual lookup even
            // when all parameters are known by finish_inferred_arguments.
            if self.is_direct()
                && field_completes
                && actual.is_unresolved()
                && expected.as_ref().is_some_and(Ty::is_unresolved)
                && parameter.is_some_and(|member| member.ty.contains_parameter())
            {
                self.require_inference();
                return Ty::unknown();
            }
            if base.is_some()
                && field_completes
                && let Some(expected) = &expected
            {
                self.constrain_types(expected, &actual);
            }
            if field_completes
                && let Some(parameter) = parameter
                && self
                    .infer_substitution(
                        &parameter.ty,
                        &actual,
                        &struct_def.generic_params,
                        &mut substitution,
                    )
                    .is_err()
            {
                return Ty::unknown();
            }
            field_tys.push((field.name, field.value, actual, field_completes));
        }
        let applied = |arguments| {
            Ty::script_struct(
                NominalTy {
                    associated_types: Default::default(),
                    declaration: struct_def.id.clone(),
                    arguments,
                },
                struct_def.is_value,
            )
        };
        let base_ty = if let Some(base) = base {
            let template = applied(
                struct_def
                    .generic_params
                    .iter()
                    .map(|param| param.as_type())
                    .collect(),
            );
            let expected = self.semantic_type(&self.inference.deep_resolve(
                &template.argument_context(&substitution, &struct_def.generic_params),
            ));
            let actual = self.infer_expr_type_expected(base, env, Some(&expected));
            let actual = self.semantic_type(&actual);
            let Ok(base_completes) = completion::expr_can_complete(
                &self.lowered.module,
                self.names,
                self.type_table,
                base,
                self.cancel,
            ) else {
                return Ty::unknown();
            };
            completes &= base_completes;
            if base_completes {
                self.constrain_types(&expected, &actual);
                if generic_match::infer(
                    &template,
                    &actual,
                    &struct_def.generic_params,
                    &mut substitution,
                    self.cancel,
                    None,
                )
                .is_err()
                {
                    return Ty::unknown();
                }
            }
            Some((actual, base_completes))
        } else {
            None
        };
        if base.is_some() && !completes {
            // An early update slot is not a produced argument. Preserve known
            // members, but let the existing termination suppression handle an
            // entirely unconstrained binder as it does without update slots.
            substitution.retain(|_, ty| {
                !matches!((self.inference.deep_resolve(ty)).kind(), TyKind::Infer(_))
            });
        }
        let Some(arguments) = self.finish_inferred_arguments(
            &mut substitution,
            parameters,
            path,
            expr_id,
            fully_supplied || !completes,
        ) else {
            return Ty::unknown();
        };
        let result = applied(arguments);
        let result = if base.is_some() {
            self.semantic_type(&self.inference.deep_resolve(&result))
        } else {
            result
        };
        if let (Some(base), Some((actual, true))) = (base, &base_ty) {
            self.check_struct_update_base(path, base, &result, actual);
        }
        let mut resolved = ResolvedStructInit {
            structure: struct_def.id.clone(),
            base_fields: Vec::new(),
            fields: Vec::with_capacity(field_count),
        };
        for (index, (name, value_expr, value_ty, field_completes)) in field_tys.iter().enumerate() {
            let (first, target) = explicit[name];
            resolved.fields.push(target.map(|field| field.id.clone()));
            // Preserve the unresolved slot. A missing label is a syntax error,
            // not a repeated or unknown identifier.
            if name.is_empty() {
                continue;
            }
            if index != first {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                        struct_name: path.to_string(),
                        reason: format!("duplicate field `{name}`"),
                    })
                    .with_span(self.lowered.module.expr_span(*value_expr)),
                );
                continue;
            }

            let Some(field) = target else {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                        struct_name: path.to_string(),
                        reason: format!("unknown field `{name}`"),
                    })
                    .with_span(self.lowered.module.expr_span(*value_expr)),
                );
                continue;
            };

            let expected = self.semantic_type(&field.ty.substitute(&substitution));
            if *field_completes {
                self.constrain_types(&expected, value_ty);
            }
            if *field_completes && self.conflicts(&expected, value_ty) {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::AssignmentTypeMismatch {
                        expected: self.declarations.display_type(&expected),
                        found: self.declarations.display_type(value_ty),
                    })
                    .with_span(self.value_span(*value_expr))
                    .with_member(field.id.clone()),
                );
            }
        }

        for field in &struct_def.fields {
            if base.is_some() {
                if !field
                    .visibility
                    .allows(field.owner.module(), self.lowered.source.module_identity())
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                            struct_name: path.to_string(),
                            reason: format!(
                                "field `{}` is not accessible for struct update",
                                field.name
                            ),
                        })
                        .with_span(self.lowered.module.expr_span(expr_id)),
                    );
                } else if !explicit.contains_key(field.name.as_str()) {
                    resolved.base_fields.push(field.id.clone());
                }
            } else if !explicit.contains_key(field.name.as_str()) {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                        struct_name: path.to_string(),
                        reason: format!("missing field `{}`", field.name),
                    })
                    .with_span(self.lowered.module.expr_span(expr_id)),
                );
            }
        }

        self.type_table.insert_struct_init(expr_id, resolved);
        result
    }

    fn struct_field_hint(
        &self,
        site: ExprId,
        context: Option<&NominalTy>,
        position: usize,
        ty: Ty,
    ) -> Ty {
        let supplied = match self.struct_targets.get(&site).map(Ty::kind) {
            Some(TyKind::Struct(owner) | TyKind::ValueStruct(owner)) => Some(owner),
            Some(_) => None,
            None => context,
        };
        let Some(target) = supplied.and_then(|owner| owner.arguments.get(position)) else {
            return inference_hint(&ty);
        };
        if target == &ty {
            return ty;
        }
        // Preserve the written Read in (Read, _) even when the other
        // position independently infers the same Read.
        let mut hint = target
            .substitute_once(|part| matches!(part.kind(), TyKind::Infer(_)).then(Ty::unknown));
        hint.recover_from(&inference_hint(&ty));
        hint
    }

    fn check_struct_update_base(
        &mut self,
        path: PathNames<'_>,
        base: ExprId,
        expected: &Ty,
        actual: &Ty,
    ) {
        let expected = self.semantic_type(&self.inference.deep_resolve(expected));
        let actual = self.semantic_type(&self.inference.deep_resolve(actual));
        if matches!(
            (actual).kind(),
            TyKind::Unknown | TyKind::Error | TyKind::Infer(_)
        ) {
            return;
        }
        // Incomplete arguments do not hide an independently wrong base category
        // or owner, including after an earlier field terminates construction.
        let same_owner = matches!(((expected).kind(), (actual).kind()), (TyKind::Struct(expected), TyKind::Struct(actual)) | (TyKind::ValueStruct(expected), TyKind::ValueStruct(actual))
            if expected.declaration == actual.declaration && expected.arguments.len() == actual.arguments.len());
        // No coercion, structural lookalike or type-changing update: even an
        // all-overridden base must have exactly the constructed owned type.
        if !same_owner || self.conflicts(&expected, &actual) {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                    struct_name: path.to_string(),
                    reason: format!(
                        "update base must have type `{}`, found `{}`",
                        self.declarations.display_type(&expected),
                        self.declarations.display_type(&actual)
                    ),
                })
                .with_span(self.lowered.module.expr_span(base)),
            );
        }
    }
}
