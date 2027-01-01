//! Transparent alias normalization and definition validation.

use crate::{
    DiagnosticBuffer,
    aggregates::{CatalogView, implementations::ImplementationSearchError},
    declarations::Declarations,
    language::LintAttribute,
    resolver::resolved::ResolvedName,
    typeck::{
        GenericBounds, ModuleSignatures, applications, associated, constraints, interfaces,
        state::TypeCheckState,
        table::{ResolvedTypeTarget, TypeReferenceFacts},
        trait_solver::BoundScope,
        ty::{TypeContext, resolve_type_in},
    },
    typed_imports::types::aliases::{CanonicalAlias, alias_references},
    types::TypeSubstitution,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        ids::TypeRefId,
        item::{Item, alias::TypeAlias, behavior::AssociatedType, function::FunctionKind},
        ty::TypeKind,
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{Ty, TyKind};
use std::iter;

pub(crate) fn prepare(
    lowered: &LoweredModule,
    alias: &TypeAlias,
    declarations: &Declarations,
    cancel: &CancellationToken,
) -> CanonicalAlias {
    let identity = declarations
        .definition(ResolvedName::TypeAlias(alias.id))
        .expect("alias declaration");
    let mut table = TypeCheckState::default();
    let mut diagnostics = DiagnosticBuffer::default();
    constraints::resolve_owner(
        lowered,
        &alias.generic_params,
        &alias.bounds,
        declarations,
        &mut table,
        &mut diagnostics,
        cancel,
    );
    let context = TypeContext {
        declarations,
        generics: &alias.generic_params,
        self_type: None,
        implementation: None,
    };
    let target = alias
        .target
        .map(|target| resolve_type_in(&lowered.module, target, context, &mut table, cancel))
        .unwrap_or(Ty::error());
    let mut bounds = constraints::parameter_bounds(
        &lowered.module,
        &alias.generic_params,
        declarations,
        table.signature_facts(),
    );
    for bound in &alias.bounds {
        if let Some(target) = table.type_ref(bound.target_ref) {
            bounds.entry(target.ty.clone()).or_default().extend(
                bound
                    .traits
                    .iter()
                    .filter_map(|reference| table.constraint(reference.ty)),
            );
        }
    }
    // Derive target errors are independent of transparent alias expansion.
    let invalid_attribute = lowered
        .module
        .item_attributes(Item::TypeAlias(alias.id))
        .find(|attribute| {
            attribute.name != "derive"
                && LintAttribute::parse(&attribute.name).is_none()
                && attribute.qualified_name().is_none()
        });
    let error = if let Some(attribute) = invalid_attribute {
        Some(format!(
            "attribute `{}` is not supported on a transparent type alias; aliases cannot declare native storage or language roles",
            attribute.name
        ))
    } else if target.is_unresolved() {
        Some("target does not resolve to a complete type (check alias argument counts and expansion limits)".into())
    } else if !within_expansion_limit(&target, &TypeSubstitution::default(), cancel) {
        Some("type alias expansion exceeds 4096 type nodes or 64 nested types".into())
    } else if !diagnostics.is_empty() {
        Some("invalid generic bounds in type alias declaration".into())
    } else {
        None
    };
    CanonicalAlias {
        parameters: declarations.parameters_of(identity),
        target: if error.is_some() { Ty::error() } else { target },
        bounds,
        error,
    }
}

/// Space for children retained in one normalized composite, not intermediate
/// alias arguments. Exhaustion preserves syntax traversal but suppresses values.
pub(crate) struct ExpansionBudget {
    pub remaining: usize,
    pub exceeded: bool,
}

impl ExpansionBudget {
    pub(crate) fn new(remaining: usize) -> Self {
        Self {
            remaining,
            exceeded: false,
        }
    }

    pub(crate) fn check(
        &mut self,
        ty: &Ty,
        substitution: &TypeSubstitution,
        cancel: &CancellationToken,
    ) -> Option<usize> {
        if !self.exceeded
            && let Some(size) = expansion_size(ty, substitution, cancel)
            && size <= self.remaining
        {
            return Some(size);
        }
        self.exceeded = true;
        self.remaining = 0;
        None
    }
}

/// Count substituted nodes before constructing an expanded type. Substitutions
/// are simultaneous: an argument's binders are not substituted a second time.
pub(crate) fn within_expansion_limit(
    ty: &Ty,
    substitution: &TypeSubstitution,
    cancel: &CancellationToken,
) -> bool {
    expansion_size(ty, substitution, cancel).is_some()
}

pub(crate) fn expansion_size(
    ty: &Ty,
    substitution: &TypeSubstitution,
    cancel: &CancellationToken,
) -> Option<usize> {
    let mut pending = vec![(ty, 0usize, true)];
    let mut count = 0usize;
    while let Some((ty, depth, substitute)) = pending.pop() {
        if cancel.check().is_err() || count >= 4096 || depth > 64 {
            return None;
        }
        let replacement = match ty.kind() {
            TyKind::Parameter(parameter) => substitution.get(parameter),
            TyKind::SelfType(owner) => substitution.receiver(owner),
            _ => None,
        };
        if substitute && let Some(argument) = replacement {
            pending.push((argument, depth, false));
            continue;
        }
        count += 1;
        let mut push = |child| pending.push((child, depth + 1, substitute));
        match ty.kind() {
            TyKind::Tuple(items) => items.iter().for_each(&mut push),
            TyKind::Function { params, result } => {
                params.iter().for_each(&mut push);
                push(result);
            }
            TyKind::Array(item) => push(item),

            TyKind::Struct(nominal)
            | TyKind::ValueStruct(nominal)
            | TyKind::Enum(nominal)
            | TyKind::Trait(nominal)
            | TyKind::NativeObject(nominal) => {
                nominal.arguments.iter().for_each(&mut push);
                nominal.associated_types.values().for_each(&mut push);
            }
            TyKind::Projection {
                arguments,
                receiver,
                interface,
                ..
            } => {
                push(receiver);
                arguments.iter().for_each(&mut push);
                interface.arguments.iter().for_each(&mut push);
                interface.associated_types.values().for_each(&mut push);
            }
            TyKind::Parameter(_)
            | TyKind::SelfType(_)
            | TyKind::Host(_)
            | TyKind::Builtin(_)
            | TyKind::Error
            | TyKind::Unknown
            | TyKind::Infer(_) => {}
        }
        if pending.len() > 4096 {
            return None;
        }
    }
    Some(count)
}

/// Validate written alias applications even when their parameters disappear from
/// the normalized target. Context belongs to the original syntax owner.
pub(super) struct AliasValidation<'a> {
    pub lowered: &'a LoweredModule,
    pub declarations: &'a Declarations,
    pub table: &'a dyn TypeReferenceFacts,
    pub catalog: &'a CatalogView<'a>,
    pub cancel: &'a CancellationToken,
}

impl AliasValidation<'_> {
    pub(super) fn uses(
        &self,
        references: impl Iterator<Item = TypeRefId>,
        bounds: &GenericBounds,
        diagnostics: &mut DiagnosticBuffer,
    ) {
        for reference in references {
            if self.cancel.check().is_err() {
                return;
            }
            if let Some(alias) = self.application_alias(reference) {
                self.application(alias, reference, bounds, diagnostics);
            }
        }
    }

    pub(super) fn storage_uses(
        &self,
        annotations: impl Iterator<Item = TypeRefId>,
        in_initializer: impl Fn(TypeRefId) -> bool,
        diagnostics: &mut DiagnosticBuffer,
    ) {
        let mut pending = annotations.collect::<Vec<_>>();
        let mut header = HashSet::default();
        while let Some(reference) = pending.pop() {
            if self.cancel.check().is_err() {
                return;
            }
            header.insert(reference);
            self.lowered
                .module
                .type_ref(reference)
                .kind
                .push_children(&mut pending);
        }
        self.uses(
            self.lowered
                .module
                .nodes
                .type_ref_sites()
                .filter_map(|(reference, _)| {
                    (in_initializer(reference) || header.contains(&reference)).then_some(reference)
                }),
            &GenericBounds::default(),
            diagnostics,
        );
    }

    fn application_alias(&self, reference: TypeRefId) -> Option<&CanonicalAlias> {
        let Some(ResolvedTypeTarget::Source(id)) = self
            .table
            .type_ref(reference)
            .and_then(|reference| reference.target.as_ref())
        else {
            return None;
        };
        self.declarations.imported_types().alias(id)
    }

    fn application(
        &self,
        alias: &CanonicalAlias,
        reference: TypeRefId,
        bounds: &GenericBounds,
        diagnostics: &mut DiagnosticBuffer,
    ) {
        let args = match &self.lowered.module.type_ref(reference).kind {
            TypeKind::Named(_) => Vec::new(),
            TypeKind::Generic { arguments, .. } => arguments
                .positional()
                .map(|arg| {
                    self.table
                        .type_ref(arg)
                        .map_or(Ty::error(), |reference| reference.ty.clone())
                })
                .collect(),
            _ => return,
        };
        if args.len() != alias.parameters.len() {
            return;
        }
        let span = self.lowered.module.type_ref_span(reference);
        let Ok(Some(scope)) =
            BoundScope::prepare(self.catalog, bounds, self.cancel, span, diagnostics)
        else {
            return;
        };
        for argument in &args {
            interfaces::validate_type(
                argument,
                self.declarations,
                self.catalog,
                span,
                diagnostics,
                self.cancel,
            );
            applications::validate_in_scope(
                applications::ApplicationContext {
                    declarations: Some(self.declarations),
                    catalog: self.catalog,
                    receiver: None,
                },
                argument,
                &scope,
                span,
                diagnostics,
                self.cancel,
            );
        }
        let substitution: TypeSubstitution = alias.parameters.iter().cloned().zip(args).collect();
        if matches!(
            applications::validate_requirements(
                applications::ApplicationContext {
                    declarations: Some(self.declarations),
                    catalog: self.catalog,
                    receiver: None
                },
                &alias.bounds,
                &substitution,
                &scope,
                span,
                diagnostics,
                self.cancel,
            ),
            Err(ImplementationSearchError::LimitExceeded)
        ) {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                    resource: "type alias bound validation",
                    limit: 4096,
                })
                .with_span(span),
            );
        }
    }

    pub(super) fn signatures(
        &self,
        signatures: &ModuleSignatures,
        diagnostics: &mut DiagnosticBuffer,
    ) {
        for alias in &self.lowered.module.headers.type_aliases {
            let Some(id) = self
                .declarations
                .definition(ResolvedName::TypeAlias(alias.id))
            else {
                continue;
            };
            let Some(template) = self.declarations.imported_types().alias(id) else {
                continue;
            };
            let span = self
                .lowered
                .module
                .item_site(Item::TypeAlias(alias.id))
                .full;
            interfaces::validate_type(
                &template.target,
                self.declarations,
                self.catalog,
                span,
                diagnostics,
                self.cancel,
            );
            applications::validate(
                applications::ApplicationContext {
                    declarations: Some(self.declarations),
                    catalog: self.catalog,
                    receiver: None,
                },
                &template.target,
                &template.bounds,
                span,
                diagnostics,
                self.cancel,
            );
        }
        let function_bounds = self.function_header_bounds(signatures);
        for (reference, _) in self.lowered.module.nodes.type_ref_sites() {
            if self.cancel.check().is_err() {
                return;
            }
            let Some(alias) = self.application_alias(reference) else {
                continue;
            };
            if let Some(&bounds) = function_bounds.get(&reference) {
                self.application(alias, reference, bounds, diagnostics);
            } else {
                let bounds = signatures.declaration_bounds(
                    self.lowered,
                    self.declarations,
                    self.lowered.module.type_ref_span(reference),
                );
                self.application(alias, reference, &bounds, diagnostics);
            }
        }
    }

    fn function_header_bounds<'a>(
        &self,
        signatures: &'a ModuleSignatures,
    ) -> HashMap<TypeRefId, &'a GenericBounds> {
        let module = &self.lowered.module;
        let inherited: HashSet<_> = module
            .headers
            .impls
            .iter()
            .flat_map(|item| &item.generic_params)
            .chain(
                module
                    .headers
                    .traits
                    .iter()
                    .flat_map(|item| &item.generic_params),
            )
            .copied()
            .collect();
        let mut bounds = HashMap::default();
        let mut pending = Vec::new();
        for signature in signatures.functions() {
            let function = &module.headers.functions[signature.id.index()];
            // Shared impl receivers and inherited binders keep the enclosing declaration's bounds.
            pending.extend(function.params.iter().filter_map(|parameter| {
                (!matches!(function.kind, FunctionKind::ImplMethod(_)) || parameter.name != "self")
                    .then_some(parameter.ty)
            }));
            pending.extend(function.return_type);
            pending.extend(
                function
                    .generic_params
                    .iter()
                    .filter(|id| !inherited.contains(id))
                    .flat_map(|id| &module.headers.generic_parameter(*id).bounds)
                    .map(|bound| bound.ty),
            );
            for bound in &function.bounds {
                pending.push(bound.target_ref);
                pending.extend(bound.traits.iter().map(|bound| bound.ty));
            }
            while let Some(reference) = pending.pop() {
                if self.cancel.check().is_err() {
                    return bounds;
                }
                bounds.insert(reference, &signature.bounds);
                module.type_ref(reference).kind.push_children(&mut pending);
            }
        }
        bounds
    }
}

impl ModuleSignatures {
    /// Checked assumptions for a non-function header in this lowering. Function
    /// and method signatures carry their own (including inherited) bounds.
    pub fn declaration_bounds(
        &self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        span: Span,
    ) -> GenericBounds {
        let module = &lowered.module;
        // Top-level item sites follow the disjoint syntax items. Methods and
        // associated members stay inside their trait or implementation site.
        let before = module
            .headers
            .items
            .partition_point(|item| module.item_site(*item).full.start <= span.start);
        let Some(&item) = module.headers.items[..before].last() else {
            return GenericBounds::default();
        };
        if span.end > module.item_site(item).full.end {
            return GenericBounds::default();
        }
        let type_bounds = |owner| {
            declarations
                .definition(owner)
                .and_then(|id| self.type_bounds(id))
                .cloned()
                .unwrap_or_default()
        };
        match item {
            Item::TypeAlias(alias) => declarations
                .definition(ResolvedName::TypeAlias(alias))
                .and_then(|id| declarations.imported_types().alias(id))
                .map(|alias| alias.bounds.clone())
                .unwrap_or_default(),
            Item::Struct(owner) => type_bounds(ResolvedName::Struct(owner)),
            Item::Enum(owner) => type_bounds(ResolvedName::Enum(owner)),
            Item::Impl(id) => {
                let item = &module.headers.impls[id.index()];
                let mut bounds = constraints::implementation_bounds(
                    module,
                    item,
                    declarations,
                    self.signature_facts(),
                );
                self.member_bounds(
                    lowered,
                    declarations,
                    &item.associated_types,
                    span,
                    &mut bounds,
                );
                bounds
            }
            Item::Trait(id) => {
                let item = &module.headers.traits[id.index()];
                let mut bounds = type_bounds(ResolvedName::Trait(id));
                self.member_bounds(
                    lowered,
                    declarations,
                    &item.associated_types,
                    span,
                    &mut bounds,
                );
                bounds
            }
            _ => GenericBounds::default(),
        }
    }

    fn member_bounds(
        &self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        members: &[AssociatedType],
        span: Span,
        bounds: &mut GenericBounds,
    ) {
        for member in members {
            let references = member
                .ty
                .into_iter()
                .chain(member.bounds.iter().map(|bound| bound.ty))
                .chain(
                    member
                        .generic_params
                        .iter()
                        .flat_map(|id| &lowered.module.headers.generic_parameter(*id).bounds)
                        .map(|bound| bound.ty),
                )
                .chain(member.parameter_bounds.iter().flat_map(|bound| {
                    iter::once(bound.target_ref).chain(bound.traits.iter().map(|bound| bound.ty))
                }));
            if references.into_iter().any(|reference| {
                let owner = lowered.module.type_ref_span(reference);
                owner.start <= span.start && span.end <= owner.end
            }) && let Some(inputs) =
                associated::member_requirements(member, declarations, self.signature_facts())
            {
                for (subject, requirements) in &inputs.bounds {
                    bounds
                        .entry(subject.clone())
                        .or_default()
                        .extend(requirements.iter().cloned());
                }
            }
        }
    }
}

pub(super) fn check_definitions(
    lowered: &LoweredModule,
    declarations: &Declarations,
    table: &mut TypeCheckState,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    for alias in &lowered.module.headers.type_aliases {
        if cancel.check().is_err() {
            return;
        }
        let Some(id) = declarations.definition(ResolvedName::TypeAlias(alias.id)) else {
            continue;
        };
        let Some(template) = declarations.imported_types().alias(id) else {
            continue;
        };
        if let Some(reason) = &template.error {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTypeAlias {
                    name: alias.name.clone(),
                    reason: reason.clone(),
                })
                .with_span(lowered.module.item_site(Item::TypeAlias(alias.id)).full),
            );
        }
        let context = TypeContext {
            declarations,
            generics: &alias.generic_params,
            self_type: None,
            implementation: None,
        };
        if let Some(target) = alias.target {
            resolve_type_in(&lowered.module, target, context, table, cancel);
        }
        // Bound validation remains at its existing semantic owner; this also
        // publishes navigation facts for declarations that are never used.
        constraints::resolve_owner(
            lowered,
            &alias.generic_params,
            &alias.bounds,
            declarations,
            table,
            diagnostics,
            cancel,
        );
        let Ok(references) = alias_references(&lowered.module, alias, cancel) else {
            return;
        };
        for reference in references {
            if matches!(&lowered.module.type_ref(reference).kind, TypeKind::Named(path) if path.single_name() == Some("_"))
            {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidTypeAlias {
                        name: alias.name.clone(),
                        reason: "alias targets cannot contain inference placeholders".into(),
                    })
                    .with_span(lowered.module.type_ref_span(reference)),
                );
            }
        }
    }
}
