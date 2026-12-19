//! Type assignment/read places and validate field, index and writeability requirements.
//! PlaceId facts describe the checked destination independently of expression values;
//! this stage checks access contracts without performing a mutation.

use crate::{
    aggregates::FieldSignature,
    resolver::resolved::ResolvedName,
    spelling::Search,
    typeck::{
        BodyTypeEnv, body::BodyChecker, completion, queries::SemaQueries, scalar::ScalarValue,
    },
    typed_imports::types::aliases::resolved_alias,
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_base::{
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{ExprId, PlaceId},
    path::PathNames,
    place::PlaceKind,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    scalar::{BuiltinType, IntegerType},
    ty::{NominalTy, Ty, TyKind},
};
use std::sync::LazyLock;

struct ReceiverFields<'a> {
    arguments: &'a [Ty],
    generic_params: &'a [NamedGenericParam],
    fields: &'a [FieldSignature],
}

impl<'a> BodyChecker<'a> {
    pub(super) fn resolve_assignment_target_type(
        &mut self,
        place_id: PlaceId,
        env: &mut BodyTypeEnv,
    ) -> Option<Ty> {
        let ty = match &self.lowered.module.place(place_id).kind {
            PlaceKind::Expr(expr) => {
                self.infer_expr_type(*expr, env);
                None
            }
            PlaceKind::Name(_) => {
                let ty = self.resolve_readable_place_type(place_id, env);
                let writable = self
                    .place_root_resolution(place_id)
                    .is_some_and(|resolved| match resolved {
                        ResolvedName::Local(id) => env
                            .local_writeability
                            .get(&id)
                            .is_some_and(|access| access.is_var()),
                        ResolvedName::Static(id) => {
                            self.lowered.module.static_item(id).writeability.is_var()
                        }
                        ResolvedName::Definition(id) => self
                            .queries()
                            .imported_static(&id)
                            .is_some_and(|item| item.writeability.is_var()),
                        _ => false,
                    });
                ty.filter(|_| writable)
            }
            PlaceKind::Field { base, name } => {
                let base_ty = self.resolve_readable_place_type(*base, env)?;
                if base_ty.is_never() {
                    self.type_table.insert_place(place_id, base_ty.clone());
                    return Some(base_ty);
                }
                let field = self.resolve_field(&base_ty, name)?;
                let id = field.id;
                let ty = self.semantic_type(&field.ty);
                let writable = field.writeability.is_var();
                self.type_table.insert_place_field(place_id, id);
                self.type_table.insert_place(place_id, ty.clone());
                writable.then_some(ty)
            }
            PlaceKind::Index { base, index } => {
                let base_ty = self
                    .resolve_readable_place_type(*base, env)
                    .unwrap_or(Ty::error());
                let context = self.index_key_context(&base_ty);
                let index_ty = self.infer_expr_type_expected(*index, env, context.as_ref());
                if base_ty.is_never() {
                    self.type_table.insert_place(place_id, base_ty.clone());
                    return Some(base_ty);
                }
                if !matches!((base_ty).kind(), TyKind::Array(_) | TyKind::Tuple(_)) {
                    let mut requested = self.aggregates.language_trait(Protocol::Index)?;
                    requested.arguments.push(index_ty.clone());
                    let (read, item) = self.select_operator(&base_ty, requested)?;
                    self.type_table.insert_place_index(place_id, read);
                    self.type_table.insert_place(place_id, item.clone());
                    let (write, method) = self.select_index_write(&base_ty, &index_ty, &item)?;
                    self.type_table
                        .insert_place_index_write(place_id, write, method);
                    return Some(item);
                }
                let ty = self.resolve_index_type(*index, &base_ty);
                let fact = ty.clone().or_else(|| match base_ty.kind() {
                    TyKind::Array(element) => Some((**element).clone()),
                    _ => None,
                });
                if let Some(fact) = fact {
                    self.type_table.insert_place(place_id, fact);
                }
                if matches!((base_ty).kind(), TyKind::Tuple(_)) {
                    self.resolve_assignment_target_type(*base, env)?;
                }
                ty
            }
        };

        if let Some(ty) = ty.clone() {
            self.type_table.insert_place(place_id, ty);
        }

        ty
    }

    /// Preserve the installed list assignment spelling as a checked method call.
    /// Index reads are general; a coincidentally named `set` on another interface
    /// does not acquire assignment syntax or native storage authority.
    fn select_index_write(
        &self,
        receiver: &Ty,
        index: &Ty,
        item: &Ty,
    ) -> Option<(NominalTy, DefinitionId)> {
        static MODULE: LazyLock<ModuleIdentity> = LazyLock::new(|| {
            ModuleIdentity::new("kagari-std", ["collections"]).expect("fixed collections module")
        });
        let owner = self
            .declarations
            .top_level(&MODULE, DefinitionKind::Trait, "MutableList")?;
        let member = self
            .declarations
            .member(owner, DefinitionKind::Method, "set", 0)?;
        let mut candidates = self.trait_bounds_for(receiver).into_iter().filter(|bound| {
            &bound.declaration == owner && bound.arguments.as_slice() == [item.clone()]
        });
        let interface = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        let contract = self.queries().trait_signature(owner)?;
        let method = self.queries().trait_method(member)?;
        if method.generic_params != contract.generic_params
            || method.bounds.values().any(|bounds| !bounds.is_empty())
        {
            return None;
        }
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        substitution.insert_receiver(owner.clone(), receiver.clone());
        let apply = |ty: &Ty| {
            self.semantic_type(
                &ty.substitute(&substitution)
                    .with_associated_types(&interface, receiver),
            )
        };
        let parameters: Vec<_> = method.params.iter().map(|param| apply(&param.ty)).collect();
        (parameters == [receiver.clone(), index.clone(), item.clone()]
            && *index == Ty::builtin(BuiltinType::U64)
            && apply(&method.return_type) == Ty::builtin(BuiltinType::Unit))
        .then_some((interface, member.clone()))
    }

    pub(super) fn resolve_readable_place_type(
        &mut self,
        place_id: PlaceId,
        env: &mut BodyTypeEnv,
    ) -> Option<Ty> {
        // Assignment diagnostics may revisit a place.
        // Its checked facts already include any index diagnostics and targets.
        if let Some(ty) = self.type_table.place_type(place_id) {
            return Some(ty);
        }
        let ty = match &self.lowered.module.place(place_id).kind {
            PlaceKind::Expr(expr) => Some(self.infer_expr_type(*expr, env)),
            PlaceKind::Name(_) => {
                self.place_root_resolution(place_id)
                    .and_then(|resolved| match resolved {
                        ResolvedName::Param(id) => env.params.get(&id).cloned(),
                        ResolvedName::Local(id) => env.locals.get(&id).cloned(),
                        ResolvedName::Const(id) => self.queries().constant_type(id).cloned(),
                        ResolvedName::Static(id) => self.queries().static_type(id).cloned(),
                        ResolvedName::Definition(id) => self
                            .queries()
                            .imported_static(&id)
                            .map(|item| self.semantic_type(&item.ty)),
                        ResolvedName::Function(_)
                        | ResolvedName::Namespace(_)
                        | ResolvedName::Module(_)
                        | ResolvedName::TypeAlias(_)
                        | ResolvedName::NativeType(_)
                        | ResolvedName::Struct(_)
                        | ResolvedName::Enum(_)
                        | ResolvedName::Trait(_) => None,
                    })
            }
            PlaceKind::Field { base, name } => {
                let base_ty = self.resolve_readable_place_type(*base, env)?;
                if base_ty.is_never() {
                    self.type_table.insert_place(place_id, base_ty.clone());
                    return Some(base_ty);
                }
                let field = self.resolve_field(&base_ty, name)?;
                self.type_table.insert_place_field(place_id, field.id);
                Some(self.semantic_type(&field.ty))
            }
            PlaceKind::Index { base, index } => {
                let base_ty = self
                    .resolve_readable_place_type(*base, env)
                    .unwrap_or(Ty::error());
                let context = self.index_key_context(&base_ty);
                let index_ty = self.infer_expr_type_expected(*index, env, context.as_ref());
                if !matches!((base_ty).kind(), TyKind::Array(_) | TyKind::Tuple(_))
                    && let Some(requested) =
                        self.aggregates
                            .language_trait(Protocol::Index)
                            .map(|mut requested| {
                                requested.arguments.push(index_ty.clone());
                                requested
                            })
                    && let Some((interface, result)) = self.select_operator(&base_ty, requested)
                {
                    self.type_table.insert_place_index(place_id, interface);
                    Some(result)
                } else {
                    self.checked_index_type(*index, &base_ty, &index_ty, *index)
                }
            }
        };

        if let Some(ty) = ty.clone() {
            self.type_table.insert_place(place_id, ty);
        }

        ty
    }

    pub(super) fn assignment_target_error_reason(
        &self,
        place_id: PlaceId,
        env: &BodyTypeEnv,
    ) -> String {
        match &self.lowered.module.place(place_id).kind {
            PlaceKind::Expr(_) => "temporary value cannot be reassigned".to_owned(),
            PlaceKind::Name(_) => self
                .place_root_resolution(place_id)
                .map(|resolved| match resolved {
                    ResolvedName::Param(_) => {
                        "function parameters are `val` bindings and cannot be reassigned"
                            .to_string()
                    }
                    ResolvedName::Local(id) => match env.local_writeability.get(&id).copied() {
                        Some(writeability) if !writeability.is_var() => {
                            "`val` binding cannot be reassigned".to_string()
                        }
                        Some(_) => "assignment target type could not be resolved".to_string(),
                        None => "unresolved assignment target".to_string(),
                    },
                    ResolvedName::Const(_) => "`const` item cannot be reassigned".to_string(),
                    ResolvedName::Static(id) => {
                        if self.lowered.module.static_item(id).writeability.is_var() {
                            "assignment target type could not be resolved".to_string()
                        } else {
                            "`static val` binding cannot be reassigned".to_string()
                        }
                    }
                    ResolvedName::Definition(id)
                        if self.queries().imported_static(&id).is_some() =>
                    {
                        "`static val` binding cannot be reassigned".to_string()
                    }
                    ResolvedName::Function(_) => "function item is not assignable".to_string(),
                    ResolvedName::Definition(_)
                    | ResolvedName::Namespace(_)
                    | ResolvedName::Module(_) => "module item is not assignable".to_string(),

                    ResolvedName::TypeAlias(_) => "type alias is not assignable".to_string(),
                    ResolvedName::NativeType(_) => {
                        "provider-owned struct declaration is not assignable".to_string()
                    }
                    ResolvedName::Struct(_) => "struct type is not assignable".to_string(),
                    ResolvedName::Enum(_) => "enum type is not assignable".to_string(),
                    ResolvedName::Trait(_) => "trait type is not assignable".to_string(),
                })
                .unwrap_or_else(|| "unresolved assignment target".to_string()),
            PlaceKind::Field { base, name } => {
                let Some(base_ty) = self.type_table.place_type(*base) else {
                    return self.assignment_target_error_reason(*base, env);
                };
                match self.resolve_field(&base_ty, name) {
                    Some(field) if !field.writeability.is_var() => {
                        format!("`val` field `{name}` cannot be assigned")
                    }
                    Some(_) => "assignment target type could not be resolved".to_string(),
                    None => format!("unknown field `{name}`"),
                }
            }
            PlaceKind::Index { base, index } => {
                let Some(base_ty) = self.type_table.place_type(*base) else {
                    return self.assignment_target_error_reason(*base, env);
                };
                if self.type_table.place_index(place_id).is_some()
                    && self.type_table.place_index_write(place_id).is_none()
                {
                    "indexed assignment requires an applicable write operation".to_string()
                } else if let Some(found) = self.type_table.expr_type(*index)
                    && let Some((expected, found)) = self.index_key_mismatch(&base_ty, &found)
                {
                    format!("expected index of type `{expected}`, found `{found}`")
                } else if self.resolve_index_type(*index, &base_ty).is_none() {
                    "indexed value is not assignable".to_string()
                } else {
                    "assignment target type could not be resolved".to_string()
                }
            }
        }
    }

    pub(super) fn place_root_resolution(&self, place_id: PlaceId) -> Option<ResolvedName> {
        let root = self.place_root(place_id);
        self.names.place_resolution(root)
    }

    pub(super) fn place_root(&self, place_id: PlaceId) -> PlaceId {
        match &self.lowered.module.place(place_id).kind {
            PlaceKind::Name(_) | PlaceKind::Expr(_) => place_id,
            PlaceKind::Field { base, .. } | PlaceKind::Index { base, .. } => self.place_root(*base),
        }
    }

    pub(super) fn checked_member_type(&mut self, receiver: &Ty, name: &str, site: ExprId) -> Ty {
        if let Some(field) = self.resolve_field(receiver, name) {
            self.type_table.insert_expr_field(site, field.id);
            return self.semantic_type(&field.ty);
        }
        if !matches!((receiver).kind(), TyKind::Unknown | TyKind::Error) {
            let site = self.lowered.module.expr_span(site);
            let mut diagnostic = Diagnostic::error(DiagnosticKind::UnknownName {
                name: name.to_owned(),
            })
            .with_span(site);
            if let Some(start) = site.end.checked_sub(name.len())
                && start >= site.start
                && self.lowered.source.text().get(start..site.end) == Some(name)
                && let Some(replacement) = self.field_spelling(receiver, name)
            {
                diagnostic = diagnostic
                    .with_span(Span::new(start, site.end))
                    .with_spelling(replacement);
            }
            self.diagnostics.push(diagnostic);
        }
        Ty::error()
    }

    fn field_spelling(&self, receiver: &Ty, name: &str) -> Option<String> {
        let mut search = Search::new(name, self.cancel)?;
        for field in self.receiver_fields(receiver)?.fields {
            search.consider(&field.name, || self.visible_field(field))?;
        }
        search.finish()
    }

    fn visible_field(&self, field: &FieldSignature) -> bool {
        field
            .visibility
            .allows(field.owner.module(), self.lowered.source.module_identity())
    }

    fn receiver_fields<'b>(&'b self, receiver: &'b Ty) -> Option<ReceiverFields<'b>> {
        let (arguments, generic_params, fields) = match receiver.kind() {
            TyKind::Struct(id) => {
                let owner = self.queries().struct_signature(&id.declaration)?;
                (
                    id.arguments.as_slice(),
                    &owner.generic_params,
                    &owner.fields,
                )
            }
            TyKind::Host(id) | TyKind::NativeObject(id) => {
                let owner = self.queries().native_type(&id.declaration)?;
                (
                    id.arguments.as_slice(),
                    &owner.generic_params,
                    &owner.fields,
                )
            }
            _ => return None,
        };
        (generic_params.len() == arguments.len()).then_some(ReceiverFields {
            arguments,
            generic_params,
            fields,
        })
    }

    pub(super) fn resolve_field(&self, receiver: &Ty, field_name: &str) -> Option<FieldSignature> {
        let ReceiverFields {
            arguments,
            generic_params,
            fields,
        } = self.receiver_fields(receiver)?;
        let substitution = generic_params
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let mut field = fields
            .iter()
            .find(|field| field.name == field_name && self.visible_field(field))?
            .clone();
        field.ty = field.ty.substitute(&substitution);
        Some(field)
    }

    pub(super) fn resolve_struct_id(&self, path: PathNames<'_>) -> Option<DefinitionId> {
        self.declarations
            .struct_definition(path, self.cancel)
            .ok()?
            .cloned()
    }

    pub(super) fn resolve_enum_id(&self, path: PathNames<'_>) -> Option<DefinitionId> {
        let resolved = self.declarations.resolve_type_path(path)?;
        if matches!(resolved, ResolvedName::Enum(_)) {
            return self.declarations.definition(resolved).cloned();
        }
        if let Some((_, alias)) = resolved_alias(self.declarations, &resolved) {
            return match alias.target.kind() {
                TyKind::Enum(ty) => Some(ty.declaration.clone()),
                _ => None,
            };
        }
        let TyKind::Enum(id) = self
            .declarations
            .imported_types()
            .resolved(&resolved)?
            .ty
            .kind()
        else {
            return None;
        };
        Some(id.declaration.clone())
    }

    // A failed overload search only has an expected key if the receiver
    // provides a single contract. Never suggest an arbitrary overload.
    fn index_key_mismatch(&self, receiver: &Ty, found: &Ty) -> Option<(String, String)> {
        let expected = if matches!(receiver.kind(), TyKind::Array(_)) {
            Ty::builtin(BuiltinType::U64)
        } else {
            let mut keys = self
                .trait_bounds_for(receiver)
                .into_iter()
                .filter(|bound| {
                    Protocol::from_definition(&bound.declaration) == Some(Protocol::Index)
                })
                .filter_map(|bound| bound.arguments.into_iter().next());
            let key = keys.next()?;
            if keys.any(|other| other != key) {
                return None;
            }
            key
        };
        (expected != *found && !found.is_unresolved() && !expected.is_unresolved()).then(|| {
            (
                self.declarations.display_type(&expected),
                self.declarations.display_type(found),
            )
        })
    }

    pub(super) fn checked_index_type(
        &mut self,
        index: ExprId,
        receiver: &Ty,
        index_ty: &Ty,
        site: ExprId,
    ) -> Option<Ty> {
        let result = self.resolve_index_type(index, receiver);
        if result.is_none()
            && !matches!((receiver).kind(), TyKind::Unknown | TyKind::Error)
            && !matches!((index_ty).kind(), TyKind::Unknown | TyKind::Error)
        {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidIndexTarget {
                    type_name: self.declarations.display_type(receiver),
                    key_mismatch: self.index_key_mismatch(receiver, index_ty),
                })
                .with_span(self.lowered.module.expr_span(site)),
            );
        }
        // An invalid index does not erase an array's or unique Index result contract.
        // Keep the diagnostic above, but let downstream member queries recover.
        // A tuple still needs a valid constant index to select a member.
        result.or_else(|| match receiver.kind() {
            TyKind::Array(element) => Some((**element).clone()),
            _ => {
                let index = self.aggregates.protocol(Protocol::Index)?;
                let mut outputs = self
                    .trait_bounds_for(receiver)
                    .into_iter()
                    .filter(|interface| &interface.declaration == index)
                    .filter_map(|interface| self.select_operator(receiver, interface))
                    .map(|(_, output)| output);
                let output = outputs.next()?;
                outputs.next().is_none().then_some(output)
            }
        })
    }

    pub(super) fn resolve_index_type(&self, index_expr: ExprId, receiver: &Ty) -> Option<Ty> {
        if receiver.is_never() {
            return Some(receiver.clone());
        }
        if !completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            index_expr,
            self.cancel,
        )
        .ok()?
        {
            return match receiver.kind() {
                TyKind::Array(element) => Some((**element).clone()),
                // No index value exists to select a particular Tuple member.
                TyKind::Tuple(_) => Some(Ty::unknown()),
                _ => None,
            };
        }
        match receiver.kind() {
            TyKind::Array(element)
                if self.type_table.expr_type(index_expr)? == Ty::builtin(BuiltinType::U64) =>
            {
                Some((**element).clone())
            }
            TyKind::Tuple(elements) => self
                .tuple_index(index_expr)
                .and_then(|index| elements.get(index).cloned()),
            _ => None,
        }
    }

    pub(super) fn tuple_index(&self, index_expr: ExprId) -> Option<usize> {
        let literal;
        let scalar = if let Some(value) = self.type_table.scalar_value(index_expr) {
            value
        } else if let ExprKind::Literal(value) = &self.lowered.module.expr(index_expr).kind {
            // Tuple positions select a type even before unsuffixed numbers default.
            literal = ScalarValue::parse(value).ok()?;
            &literal
        } else {
            return None;
        };
        match scalar {
            ScalarValue::Integer {
                value,
                ty: IntegerType::I32,
            } => usize::try_from(*value).ok(),
            _ => None,
        }
    }
}
