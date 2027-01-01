//! Scalar associated constants share the ordinary const-safe evaluator.

use crate::{
    AnalyzedModule, DiagnosticBuffer,
    aggregates::{
        CatalogView, InherentConstSignature, candidates::type_head,
        implementations::ImplementationSearchError,
    },
    declarations::Declarations,
    typeck::{
        GenericBounds,
        members::MemberQuery,
        queries::SemaQueries,
        state::TypeCheckState,
        table::SignatureFacts,
        ty::{TypeContext, resolve_type_in},
    },
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        attribute::AssociatedOwner,
        ids::{ExprId, HirOwner},
        item::Item,
    },
    lower::LoweredModule,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind, matching::impl_headers_overlap},
};

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};

fn error(name: &str, reason: &str, span: Span) -> Diagnostic {
    Diagnostic::error(DiagnosticKind::InvalidAssociatedConst {
        name: name.into(),
        reason: reason.into(),
    })
    .with_span(span)
}

pub(crate) fn scalar_type(ty: &Ty) -> bool {
    matches!(
        (ty).kind(),
        TyKind::Builtin(
            BuiltinType::Unit
                | BuiltinType::Bool
                | BuiltinType::I8
                | BuiltinType::I16
                | BuiltinType::I32
                | BuiltinType::I64
                | BuiltinType::U8
                | BuiltinType::U16
                | BuiltinType::U32
                | BuiltinType::U64
                | BuiltinType::F32
                | BuiltinType::F64
                | BuiltinType::Char
        )
    )
}

pub(super) fn prepare(
    lowered: &LoweredModule,
    declarations: &Declarations,
    table: &mut TypeCheckState,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    let owners = lowered
        .module
        .headers
        .traits
        .iter()
        .map(|item| {
            (
                &item.associated_consts,
                &item.generic_params,
                Some(item.id),
                None,
            )
        })
        .chain(lowered.module.headers.impls.iter().map(|item| {
            (
                &item.associated_consts,
                &item.generic_params,
                None,
                Some(item.id),
            )
        }));
    for (members, generics, self_type, implementation) in owners {
        let mut names = HashSet::default();
        for member in members {
            if cancel.check().is_err() {
                return;
            }
            let span = lowered.module.type_ref_span(member.name_ref);
            if !names.insert(&member.name) {
                diagnostics.push(error(&member.name, "duplicate declaration", span));
            }
            let ty = resolve_type_in(
                &lowered.module,
                member.ty,
                TypeContext {
                    declarations,
                    generics,
                    self_type,
                    implementation,
                },
                table,
                cancel,
            );
            if !scalar_type(&ty) {
                diagnostics.push(error(
                    &member.name,
                    "requires a v1 const-safe scalar type",
                    span,
                ));
            }
            if let Some(initializer) = member.initializer
                && lowered.module.constant(initializer).ty.is_some()
            {
                table
                    .signature_mut()
                    .insert_declared_const_type(initializer, ty);
            }
            if implementation.is_some() && member.initializer.is_none() {
                diagnostics.push(error(
                    &member.name,
                    "impl constants require an initializer",
                    span,
                ));
            }
        }
    }
}

pub(super) enum SelectionError {
    Search(ImplementationSearchError),
    Invalid(&'static str),
}

/// Select a direct definition only after checking its typed receiver, requirements and visibility.
pub(super) fn select_inherent<'a>(
    query: &MemberQuery<'a>,
    candidates: impl SemaQueries<'a>,
    name: &str,
    importer: &ModuleIdentity,
) -> Result<Option<(DefinitionId, &'a InherentConstSignature)>, SelectionError> {
    let mut selected = None;
    let mut hidden = false;
    for candidate in candidates.inherent_consts(query.receiver, query.cancel) {
        let (id, item) =
            candidate.map_err(|_| SelectionError::Search(ImplementationSearchError::Cancelled))?;
        if item.site.name != name {
            continue;
        }
        if !query
            .inherent_const_applies(item)
            .map_err(SelectionError::Search)?
        {
            continue;
        }
        if !item.visibility.allows(id.module(), importer) {
            hidden = true;
            continue;
        }
        if selected.is_some() {
            return Err(SelectionError::Invalid("ambiguous inherent constant"));
        }
        selected = Some((id.clone(), item));
    }
    if selected.is_none() && hidden {
        Err(SelectionError::Invalid(
            "constant is not visible in this module",
        ))
    } else {
        Ok(selected)
    }
}

/// Probe the same applicability rule as `select_inherent`, before access
/// checking. The caller has excluded explicitly qualified trait paths.
pub(crate) fn may_shadow(
    catalog: &CatalogView<'_>,
    item: &InherentConstSignature,
    facts: &AnalyzedModule,
    reads: impl Iterator<Item = Result<ExprId, Cancelled>>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let head = type_head(&item.owner);
    let mut current = None;
    let mut assumptions = GenericBounds::default();
    for expr in reads {
        let expr = expr?;
        let Some(read) = facts.typed.type_table().associated_const(expr) else {
            continue;
        };
        if read.interface.is_none() || facts.names.expr_resolution(expr).is_some() {
            continue;
        }
        let receiver = &read.receiver;
        if let (Some(owner), Some(actual)) = (&head, type_head(receiver))
            && *owner != actual
        {
            continue;
        }

        // HIR visits expressions in body order. Only bounded candidates
        // need the caller's assumptions, shared until the next body.
        if !item.bounds.is_empty() && current != Some(expr.owner()) {
            let HirOwner::Body(owner) = expr.owner() else {
                return Ok(true);
            };
            assumptions = match facts.typed.body_assumptions(
                &facts.lowered,
                &facts.declarations,
                owner,
                catalog,
                cancel,
            ) {
                Ok(Some(bounds)) => bounds,
                Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
                Ok(None) | Err(ImplementationSearchError::LimitExceeded) => return Ok(true),
            };
            current = Some(expr.owner());
        }
        let query = MemberQuery {
            aggregates: catalog,
            receiver,
            assumptions: &assumptions,
            cancel,
        };
        match query.inherent_const_may_apply(item) {
            Ok(false) => continue,
            Ok(true) | Err(ImplementationSearchError::LimitExceeded) => return Ok(true),
            Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
        }
    }
    Ok(false)
}

pub(crate) fn validate(
    lowered: &LoweredModule,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
    table: &SignatureFacts,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    let mut inherent_headers: HashMap<&str, Vec<&Ty>> = HashMap::default();
    for item in &lowered.module.headers.impls {
        if cancel.check().is_err() {
            return;
        }
        if item.trait_ref.is_none() {
            if let Some(receiver) = item
                .for_type
                .and_then(|ty| table.type_ref(ty))
                .filter(|ty| !ty.ty.is_unresolved())
            {
                for (index, member) in item.associated_consts.iter().enumerate() {
                    if cancel.check().is_err() {
                        return;
                    }
                    let previous = inherent_headers.entry(&member.name).or_default();
                    if previous
                        .iter()
                        .any(|other| impl_headers_overlap(&receiver.ty, &[], other, &[]))
                    {
                        diagnostics.push(error(
                            &member.name,
                            "duplicate inherent constant on overlapping receivers",
                            lowered
                                .module
                                .associated_const_site(AssociatedOwner::Impl(item.id), index)
                                .full,
                        ));
                    }
                    previous.push(&receiver.ty);
                }
            }
            continue;
        }
        let contract = declarations
            .impl_identity(item.id)
            .and_then(|id| catalog.implementation_signature(id))
            .and_then(|signature| catalog.trait_(&signature.trait_type.declaration));
        let mut defined = HashSet::default();
        for member in &item.associated_consts {
            let id = contract.and_then(|owner| {
                declarations.member(&owner.id, DefinitionKind::Const, &member.name, 0)
            });
            let expected = id
                .as_ref()
                .and_then(|id| contract?.associated_consts.get(id));
            let span = lowered.module.type_ref_span(member.name_ref);
            let Some(expected) = expected else {
                diagnostics.push(error(
                    &member.name,
                    "expected a constant declared by the implemented trait",
                    span,
                ));
                continue;
            };
            defined.insert(id.expect("constant identity"));
            if table
                .type_ref(member.ty)
                .is_none_or(|ty| ty.ty != expected.ty)
            {
                diagnostics.push(error(
                    &member.name,
                    "type differs from the trait declaration",
                    span,
                ));
            }
        }
        if let Some(contract) = contract {
            for (id, member) in &contract.associated_consts {
                if member.initializer.is_none() && !defined.contains(id) {
                    diagnostics.push(error(
                        id.name().expect("named declaration"),
                        "missing definition in trait implementation",
                        lowered.module.item_site(Item::Impl(item.id)).full,
                    ));
                }
            }
        }
    }
}
