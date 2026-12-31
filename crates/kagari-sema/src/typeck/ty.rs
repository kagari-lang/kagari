//! Translate HIR type spelling into semantic types using declaration/generic context.
//! Resolved types and target identities are recorded by TypeRefId for later queries;
//! invalid or incomplete spelling produces diagnostics and recovery types.

use crate::{
    DiagnosticBuffer,
    declarations::{DeclarationId, Declarations},
    language::types::TypeConstructor,
    resolver::resolved::ResolvedName,
    spelling::Search,
    typeck::{
        aliases::ExpansionBudget,
        associated,
        state::TypeCheckState,
        table::{ResolvedTypeRef, ResolvedTypeTarget},
    },
    typed_imports::types::aliases::CanonicalAlias,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::hir::{
    ids::{BodyOwner, GenericParamId, HirOwner, ImplId, TraitId, TypeRefId},
    item::{Module, behavior::Impl, function::FunctionKind},
    path::PathNames,
    ty::{TypeArgument, TypeArguments, TypeKind},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    names::NameNamespace,
    scalar::BuiltinType,
    surface::builtin_types,
    ty::{NominalTy, Ty, TyKind, TypeFlags},
};
use std::iter;

/// A missing syntax slot already has a parser diagnostic. An unresolvable
/// written name or an unsolved inference variable still needs a diagnostic,
/// including when it occurs beside a missing slot in the same signature.
pub(super) fn needs_type_diagnostic(ty: &Ty) -> bool {
    let flags = ty.flags();
    flags.contains(TypeFlags::HAS_ERROR) || flags.contains(TypeFlags::HAS_INFER)
}

/// Only tuples expose their elements. Do not inspect type arguments or defer
/// this check to instantiation: a parameter may sit beside a concrete handle.
pub(super) fn check_script_storage(
    ty: &Ty,
    span: impl FnOnce() -> Span,
    diagnostics: &mut DiagnosticBuffer,
) {
    fn exposed_host(ty: &Ty) -> Option<&Ty> {
        match ty.kind() {
            TyKind::Host(_) => Some(ty),
            TyKind::Tuple(items) => items.iter().find_map(exposed_host),
            _ => None,
        }
    }

    if let Some(host) = exposed_host(ty) {
        diagnostics.push(
            Diagnostic::error(DiagnosticKind::InvalidHostStorage {
                type_name: host.display_name(),
            })
            .with_span(span()),
        );
    }
}

/// Borrowed declaration environment for resolving one written type.
#[derive(Debug, Clone, Copy)]
pub(super) struct TypeContext<'a> {
    /// Declaration and imported type names visible at the type occurrence.
    pub declarations: &'a Declarations,
    /// Generic parameter names mapped to their canonical semantic parameters.
    pub generics: &'a [GenericParamId],
    /// Semantic replacement for Self, when the enclosing declaration defines one.
    pub self_type: Option<TraitId>,
    /// Enclosing implementation identity, when resolving implementation-specific types.
    pub implementation: Option<ImplId>,
}

impl TypeContext<'_> {
    pub(super) fn with_owner(mut self, kind: FunctionKind) -> Self {
        match kind {
            FunctionKind::TraitMethod(id) => self.self_type = self.self_type.or(Some(id)),
            FunctionKind::ImplMethod(id) => self.implementation = self.implementation.or(Some(id)),
            FunctionKind::User | FunctionKind::Local { .. } => {}
        }
        self
    }

    pub(super) fn unknown_type(
        self,
        module: &Module,
        ty: TypeRefId,
        kind: DiagnosticKind,
        cancel: &CancellationToken,
    ) -> Diagnostic {
        let diagnostic = Diagnostic::error(kind).with_span(module.type_ref_span(ty));
        if let TypeKind::Named(path) = module.type_ref(ty).kind
            && let Some(name) = path.single_name()
            && let Some(replacement) = self.type_spelling(module, name, cancel)
        {
            return diagnostic.with_spelling(replacement);
        }
        diagnostic
    }

    fn type_spelling(
        self,
        module: &Module,
        name: &str,
        cancel: &CancellationToken,
    ) -> Option<String> {
        let mut search = Search::new(name, cancel)?;
        for generic in self.generics {
            search.consider(&module.headers.generic_parameter(*generic).name, || true)?;
        }
        for builtin in builtin_types() {
            search.consider(builtin.name, || {
                !matches!(
                    builtin.ty,
                    BuiltinType::String | BuiltinType::Never | BuiltinType::Unit
                )
            })?;
        }
        let names = self.declarations.names();
        for spelling in names.spellings() {
            search.consider(spelling, || {
                matches!(
                    names.candidates(spelling, NameNamespace::Type),
                    Some(([_], _))
                ) && names
                    .lookup(spelling, NameNamespace::Type)
                    .and_then(|hit| hit.target())
                    .is_some()
            })?;
        }
        let replacement = search.finish()?;
        let reference = resolve_path_reference(module, PathNames::single(&replacement), self, true);
        if reference.ty.is_unresolved()
            || alias_target(reference.target.as_ref(), self.declarations)
                .is_some_and(|alias| !alias.parameters.is_empty())
            || matches!(reference.ty.kind(), TyKind::Struct(ty) | TyKind::ValueStruct(ty) | TyKind::Enum(ty) | TyKind::Trait(ty) | TyKind::NativeObject(ty) if !ty.arguments.is_empty())
        {
            return None;
        }
        Some(replacement)
    }
}

fn alias_target<'a>(
    target: Option<&ResolvedTypeTarget>,
    declarations: &'a Declarations,
) -> Option<&'a CanonicalAlias> {
    let ResolvedTypeTarget::Source(id) = target? else {
        return None;
    };
    declarations.imported_types().alias(id)
}

pub(super) fn native_type(
    target: Option<ResolvedTypeTarget>,
    declarations: &Declarations,
) -> Option<TypeConstructor> {
    let ResolvedTypeTarget::Source(definition) = target? else {
        return None;
    };
    if let Some(ResolvedName::NativeType(id)) = declarations.definition_target(&definition) {
        return declarations.native_type(id).or_else(|| {
            Some(TypeConstructor::Native {
                arity: declarations.parameters_of(&definition).len(),
                declaration: definition,
            })
        });
    }
    let imported = declarations.imported_types().by_declaration(&definition)?;
    if let Some(kind) = &imported.native_type {
        return Some(kind.clone());
    }
    let TyKind::NativeObject(nominal) = imported.ty.kind() else {
        return None;
    };
    Some(TypeConstructor::Native {
        declaration: nominal.declaration.clone(),
        arity: nominal.arguments.len(),
    })
}

pub(super) fn resolve_path_reference(
    module: &Module,
    path: PathNames<'_>,
    context: TypeContext<'_>,
    materialize_alias: bool,
) -> ResolvedTypeRef {
    let single_name = path.single_name();
    let mut target = None;
    let ty = (|| {
        if let Some(param) = single_name.and_then(|name| {
            context
                .generics
                .iter()
                .rev()
                .copied()
                .find(|param| module.headers.generic_parameter(*param).name == name)
        }) {
            let param = context.declarations.generic_type(param)?;
            if let Some(owner) = param.owner.authored() {
                target = Some(ResolvedTypeTarget::Generic {
                    owner: owner.clone(),
                    position: param.position,
                });
            }
            Some(param.as_type())
        } else if single_name == Some("Self") && context.self_type.is_some() {
            let definition = context
                .declarations
                .definition(ResolvedName::Trait(context.self_type?))?;
            target = Some(ResolvedTypeTarget::Source(definition.clone()));
            Some(Ty::self_type(definition.clone()))
        } else if let Some(ty) = single_name
            .and_then(Ty::from_name)
            .filter(|ty| *ty != Ty::builtin(BuiltinType::String))
        {
            Some(ty)
        } else {
            context
                .declarations
                .resolve_type_path(path)
                .and_then(|resolved| {
                    resolve_declaration_reference(
                        module,
                        resolved,
                        context,
                        materialize_alias,
                        &mut target,
                    )
                })
        }
    })();
    ResolvedTypeRef {
        ty: ty.unwrap_or(Ty::error()),
        target,
    }
}

fn resolve_declaration_reference(
    module: &Module,
    resolved: ResolvedName,
    context: TypeContext<'_>,
    materialize_alias: bool,
    target: &mut Option<ResolvedTypeTarget>,
) -> Option<Ty> {
    if let Some(imported) = context.declarations.imported_types().resolved(&resolved) {
        *target = Some(ResolvedTypeTarget::Source(match &imported.declaration.id {
            DeclarationId::Definition(id) => id.clone(),
            _ => return None,
        }));
        if !materialize_alias && alias_target(target.as_ref(), context.declarations).is_some() {
            return Some(Ty::error());
        }
        return Some(imported.ty.clone());
    }
    let definition = context.declarations.definition(resolved.clone())?.clone();
    if let ResolvedName::TypeAlias(_) = resolved {
        *target = Some(ResolvedTypeTarget::Source(definition.clone()));
        if !materialize_alias {
            return Some(Ty::error());
        }
        return Some(
            context
                .declarations
                .imported_types()
                .alias(&definition)?
                .target
                .clone(),
        );
    }
    let arguments = context
        .declarations
        .parameters_of(&definition)
        .into_iter()
        .map(|param| param.as_type())
        .collect::<Vec<_>>();
    *target = Some(ResolvedTypeTarget::Source(definition.clone()));
    Some(match resolved {
        ResolvedName::NativeType(_) => {
            return native_type(target.clone(), context.declarations)?.apply(&arguments);
        }
        ResolvedName::Struct(id) => Ty::script_struct(
            NominalTy {
                associated_types: Default::default(),
                declaration: definition,
                arguments,
            },
            module.headers.structs[id.index()].is_value,
        ),
        ResolvedName::Enum(_) => Ty::enumeration(NominalTy {
            associated_types: Default::default(),
            declaration: definition,
            arguments,
        }),
        ResolvedName::Trait(_) => Ty::interface(NominalTy {
            associated_types: Default::default(),
            declaration: definition,
            arguments,
        }),
        _ => return None,
    })
}

fn associated_member<'a>(
    declarations: &Declarations,
    owner: &DefinitionId,
    name: &'a str,
) -> Option<(DefinitionId, &'a str)> {
    declarations
        .member(owner, DefinitionKind::AssociatedType, name, 0)
        .cloned()
        .map(|id| (id, name))
}

pub(super) fn resolve_type(
    module: &Module,
    ty: TypeRefId,
    declarations: &Declarations,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
) -> Ty {
    resolve_type_in(
        module,
        ty,
        TypeContext {
            declarations,
            generics: &[],
            self_type: None,
            implementation: None,
        },
        table,
        cancel,
    )
}

/// An impl head is shared by all members. Its receiver may first be needed
/// while preparing associated types or bounds, before the ordinary header
/// pass. Never re-resolve it in a member's possibly shadowing binder scope.
pub(super) fn impl_header_type(
    module: &Module,
    item: &Impl,
    ty: TypeRefId,
    declarations: &Declarations,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
) -> Ty {
    if let Some(resolved) = table.type_ref(ty) {
        return resolved.ty.clone();
    }
    let context = TypeContext {
        declarations,
        generics: &item.generic_params,
        self_type: None,
        implementation: None,
    };
    resolve_type_in(module, ty, context, table, cancel)
}

/// Resolves a TypeRefId with explicit generic/Self context, recording facts and recovery diagnostics.
pub(super) fn resolve_type_in(
    module: &Module,
    ty: TypeRefId,
    context: TypeContext<'_>,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
) -> Ty {
    resolve_type_bounded(
        module,
        ty,
        context,
        table,
        cancel,
        &mut ExpansionBudget::new(4096),
    )
}

fn resolve_type_bounded(
    module: &Module,
    ty: TypeRefId,
    context: TypeContext<'_>,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
    budget: &mut ExpansionBudget,
) -> Ty {
    if let Some(inferred) = table.inference_holes.get(&ty) {
        let inferred = if let Some(size) = budget.check(inferred, &Default::default(), cancel) {
            budget.remaining -= size;
            inferred.clone()
        } else {
            Ty::error()
        };
        table.insert_type_ref(
            ty,
            ResolvedTypeRef {
                ty: inferred.clone(),
                target: None,
            },
        );
        return inferred;
    }

    if cancel.check().is_err() || !table.resolving_types.insert(ty) {
        return Ty::error();
    }
    let context = if let HirOwner::Body(BodyOwner::Function(function)) = ty.owner() {
        context.with_owner(module.headers.functions[function.index()].kind)
    } else {
        context
    };
    let mut target = None;
    let resolved = match module.type_ref(ty).kind {
        TypeKind::Named(path) if path.single_name() == Some("<missing>") => Ty::unknown(),
        TypeKind::Named(path)
            if path.single_name() == Some("Self") && context.implementation.is_some() =>
        {
            context
                .implementation
                .and_then(|id| module.headers.impls.get(id.index()))
                .and_then(|item| {
                    item.for_type.map(|receiver| {
                        impl_header_type(
                            module,
                            item,
                            receiver,
                            context.declarations,
                            table,
                            cancel,
                        )
                    })
                })
                .unwrap_or(Ty::error())
        }
        TypeKind::Named(path) => {
            let reference = resolve_path_reference(module, path, context, false);
            target = reference.target;
            if reference.ty == Ty::error()
                && path.len() > 1
                && alias_target(target.as_ref(), context.declarations).is_none()
            {
                let resolved = associated::resolve_projection_path(
                    module,
                    path,
                    Vec::new(),
                    context,
                    table,
                    cancel,
                );
                target = resolved.target;
                resolved.ty
            } else {
                match reference.ty.kind() {
                    _ if alias_target(target.as_ref(), context.declarations).is_some() => {
                        alias_target(target.as_ref(), context.declarations)
                            .expect("alias target")
                            .apply(&[], false, budget, cancel)
                    }
                    _ if native_type(target.clone(), context.declarations)
                        .is_some_and(|kind| kind.arity() != 0) =>
                    {
                        Ty::error()
                    }
                    TyKind::NativeObject(ty)
                    | TyKind::Struct(ty)
                    | TyKind::ValueStruct(ty)
                    | TyKind::Enum(ty)
                    | TyKind::Trait(ty)
                        if !ty.arguments.is_empty() =>
                    {
                        Ty::error()
                    }
                    _ => reference.ty,
                }
            }
        }
        TypeKind::Generic {
            path,
            arguments,
            callable_syntax,
        } => {
            let reference = resolve_path_reference(module, path, context, false);
            target = reference.target;
            // Visit every argument even if an earlier one cannot resolve.
            let args = arguments
                .positional()
                .map(|arg| resolve_type_argument(module, arg, context, table, cancel, budget))
                .collect::<Vec<_>>();
            let resolved_bindings = arguments
                .bindings()
                .map(|(member, ty)| {
                    (
                        member,
                        resolve_type_argument(module, ty, context, table, cancel, budget),
                    )
                })
                .collect::<Vec<_>>();
            let has_bindings = !resolved_bindings.is_empty();
            if reference.ty.is_unresolved()
                && path.len() > 1
                && !has_bindings
                && alias_target(target.as_ref(), context.declarations).is_none()
            {
                let resolved =
                    associated::resolve_projection_path(module, path, args, context, table, cancel);
                target = resolved.target;
                resolved.ty
            } else if let Some(alias) = alias_target(target.as_ref(), context.declarations) {
                if !has_bindings && !callable_syntax {
                    alias.apply(&args, table.solving_binding_annotation, budget, cancel)
                } else {
                    Ty::error()
                }
            } else {
                match native_type(target.clone(), context.declarations) {
                    Some(kind) if kind.arity() != 0 && !has_bindings && !callable_syntax => {
                        kind.apply(&args).unwrap_or(Ty::error())
                    }
                    Some(_) => Ty::error(),
                    None => {
                        let mut kind = reference.ty.into_kind();
                        match &mut kind {
                            TyKind::Struct(nominal)
                            | TyKind::ValueStruct(nominal)
                            | TyKind::Enum(nominal)
                                if !nominal.arguments.is_empty()
                                    && nominal.arguments.len() == args.len()
                                    && !has_bindings =>
                            {
                                nominal.arguments = args;
                                Ty::new(kind)
                            }
                            TyKind::Trait(nominal)
                                if nominal.arguments.len() == args.len()
                                    && (!nominal.arguments.is_empty() || has_bindings)
                                    && !arguments.positional_after_binding()
                                    && (!callable_syntax
                                        || Protocol::from_definition(&nominal.declaration)
                                            == Some(Protocol::Fn)) =>
                            {
                                nominal.arguments = args;
                                let mut valid = true;
                                for (member, value) in resolved_bindings {
                                    let Some((id, name)) = associated_member(
                                        context.declarations,
                                        &nominal.declaration,
                                        member,
                                    ) else {
                                        valid = false;
                                        continue;
                                    };
                                    valid &= associated::member_arity(
                                        module,
                                        context.declarations,
                                        &nominal.declaration,
                                        name,
                                    ) == Some(0)
                                        && nominal.associated_types.insert(id, value).is_none();
                                }
                                if valid { Ty::new(kind) } else { Ty::error() }
                            }
                            _ => Ty::error(),
                        }
                    }
                }
            }
        }
        TypeKind::Projection {
            receiver,
            trait_ref,
            member,
            arguments,
        } => {
            let receiver = resolve_type_argument(module, receiver, context, table, cancel, budget);
            let interface =
                resolve_type_argument(module, trait_ref, context, table, cancel, budget);
            let mut positional = Vec::new();
            let mut has_bindings = false;
            for argument in arguments.entries() {
                let argument_ty =
                    resolve_type_argument(module, argument.ty(), context, table, cancel, budget);
                match argument {
                    TypeArgument::Positional(_) => positional.push(argument_ty),
                    TypeArgument::Binding(..) => has_bindings = true,
                }
            }
            let selected = match interface.kind() {
                TyKind::Trait(interface) if !has_bindings => {
                    associated_member(context.declarations, &interface.declaration.clone(), member)
                }
                _ => None,
            };
            if let Some((id, name)) = selected {
                let resolved = associated::qualified_projection(
                    module,
                    receiver,
                    interface,
                    (name, positional),
                    context,
                    table,
                    cancel,
                );
                if resolved != Ty::error() {
                    target = Some(ResolvedTypeTarget::AssociatedType(id));
                }
                resolved
            } else {
                Ty::error()
            }
        }
        TypeKind::Tuple(elements) => {
            if elements.is_empty() {
                Ty::from_name("()").expect("unit builtin")
            } else {
                resolve_composite_members(module, elements.iter(), context, table, cancel, budget)
                    .map_or(Ty::error(), Ty::tuple)
            }
        }
        TypeKind::Array(element) => {
            resolve_composite_members(module, iter::once(element), context, table, cancel, budget)
                .map_or(Ty::error(), |mut members| {
                    Ty::array(Box::new(members.pop().expect("array element")))
                })
        }
        TypeKind::Function { params, result } => resolve_composite_members(
            module,
            params.iter().chain(iter::once(result)),
            context,
            table,
            cancel,
            budget,
        )
        .map_or(Ty::error(), |mut members| {
            let result = Box::new(members.pop().expect("function result"));
            Ty::new(TyKind::Function {
                params: members,
                result,
            })
        }),
    };

    let resolved = if let Some(size) = budget.check(&resolved, &Default::default(), cancel) {
        budget.remaining -= size;
        resolved
    } else {
        Ty::error()
    };
    table.resolving_types.remove(&ty);
    table.insert_type_ref(
        ty,
        ResolvedTypeRef {
            ty: resolved.clone(),
            target,
        },
    );
    resolved
}

// Alias arguments can disappear from the final type, so they have independent
// shape limits. Once the enclosing composite is full, only recovery facts remain.
fn resolve_type_argument(
    module: &Module,
    ty: TypeRefId,
    context: TypeContext<'_>,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
    enclosing: &ExpansionBudget,
) -> Ty {
    let limit = if enclosing.exceeded || enclosing.remaining == 0 {
        0
    } else {
        4096
    };
    resolve_type_bounded(
        module,
        ty,
        context,
        table,
        cancel,
        &mut ExpansionBudget::new(limit),
    )
}

fn resolve_composite_members(
    module: &Module,
    members: impl Iterator<Item = TypeRefId>,
    context: TypeContext<'_>,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
    budget: &mut ExpansionBudget,
) -> Option<Vec<Ty>> {
    let mut children = ExpansionBudget::new(budget.remaining.saturating_sub(1));
    let mut resolved = Vec::new();
    for member in members {
        let ty = resolve_type_bounded(module, member, context, table, cancel, &mut children);
        if !children.exceeded {
            resolved.push(ty);
        }
    }
    if children.exceeded {
        budget.exceeded = true;
        budget.remaining = 0;
        None
    } else {
        Some(resolved)
    }
}

pub(super) fn display_type(module: &Module, ty: TypeRefId) -> String {
    match module.type_ref(ty).kind {
        TypeKind::Named(path) => path.to_string(),
        TypeKind::Generic {
            path, arguments, ..
        } => format!("{path}<{}>", display_type_arguments(module, arguments)),
        TypeKind::Projection {
            receiver,
            trait_ref,
            member,
            arguments,
        } => {
            let suffix = if arguments.is_empty() {
                String::new()
            } else {
                format!("<{}>", display_type_arguments(module, arguments))
            };
            format!(
                "<{} as {}>::{member}{suffix}",
                display_type(module, receiver),
                display_type(module, trait_ref),
            )
        }
        TypeKind::Tuple(elements) => {
            let inner = elements
                .iter()
                .map(|element| display_type(module, element))
                .collect::<Vec<_>>()
                .join(", ");
            if elements.len() == 1 {
                format!("({inner},)")
            } else {
                format!("({inner})")
            }
        }
        TypeKind::Array(element) => format!("[{}]", display_type(module, element)),
        TypeKind::Function { params, result } => format!(
            "fn({}) -> {}",
            params
                .iter()
                .map(|param| display_type(module, param))
                .collect::<Vec<_>>()
                .join(", "),
            display_type(module, result),
        ),
    }
}

fn display_type_arguments(module: &Module, arguments: TypeArguments<'_>) -> String {
    arguments
        .entries()
        .map(|argument| match argument {
            TypeArgument::Positional(ty) => display_type(module, ty),
            TypeArgument::Binding(member, ty) => format!("{member} = {}", display_type(module, ty)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}
