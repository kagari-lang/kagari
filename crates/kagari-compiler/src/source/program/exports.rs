//! Translate checked source references once; executable layers retain only identities.

use crate::source::admission::CheckedCompilation;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_exec::exports::{ExportNamespace, ProgramExports, TypeExport};
use kagari_hir::imports::{SourceDeclRef, SourceItem};
use kagari_sema::{
    program::exports::TypeExport as SourceTypeExport, resolver::resolved::ResolvedName,
};
use kagari_types::ty::{Ty, TyKind, substitution::TypeTransformError};
use std::{cmp::Ordering, collections::HashSet};

pub(super) fn lower(
    program: &CheckedCompilation<'_>,
    cancel: &CancellationToken,
) -> Result<ProgramExports, DefinitionReferenceError> {
    check_cancel(cancel)?;
    let declaration = |source: &SourceDeclRef| -> Result<DefinitionId, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let module = program
            .source_module(source.unit)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let SourceItem::Function(id) = source.item else {
            return Err(DefinitionReferenceError::InvalidContract);
        };
        module
            .environment()
            .definition(ResolvedName::Function(id))
            .cloned()
            .ok_or(DefinitionReferenceError::InvalidContract)
    };
    Ok(ProgramExports {
        namespaces: program
            .exports()
            .namespaces()
            .iter()
            .map(|(identity, namespace)| {
                check_cancel(cancel)?;
                Ok((
                    identity.clone(),
                    ExportNamespace {
                        modules: namespace.modules.clone(),
                        data: namespace.data.clone(),
                        types: namespace
                            .types
                            .iter()
                            .map(|(name, export)| {
                                check_cancel(cancel)?;
                                let export = match export {
                                    SourceTypeExport::Declaration(id) => {
                                        TypeExport::Declaration(id.clone())
                                    }
                                    SourceTypeExport::Closed(ty) => {
                                        TypeExport::Closed((ty).clone())
                                    }
                                    SourceTypeExport::OpenAlias { arity } => {
                                        TypeExport::OpenAlias { arity: *arity }
                                    }
                                };
                                Ok((name.clone(), export))
                            })
                            .collect::<Result<_, DefinitionReferenceError>>()?,
                        functions: namespace
                            .functions
                            .iter()
                            .map(|(name, source)| Ok((name.clone(), declaration(source)?)))
                            .collect::<Result<_, DefinitionReferenceError>>()?,
                    },
                ))
            })
            .collect::<Result<_, DefinitionReferenceError>>()?,
        entry: program.exports().entry().map(declaration).transpose()?,
    })
}

/// Export-only applications use the supplying module's ordinary bounded layout queue.
/// Structs need binding layouts; enums also supply payload evidence for structural
/// application-bound proofs. This includes nested applications without granting
/// object authority to non-object aliases. Open aliases never contribute a template.
pub(super) fn layout_requests(
    exports: &ProgramExports,
    cancel: &CancellationToken,
) -> Result<Vec<Ty>, DefinitionReferenceError> {
    let mut roots = HashSet::new();
    for export in exports
        .namespaces
        .values()
        .flat_map(|namespace| namespace.types.values())
    {
        check_cancel(cancel)?;
        let TypeExport::Closed(ty) = export else {
            continue;
        };
        if !ty.within_wire_limits() {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            check_cancel(cancel)?;
            match ty.kind() {
                TyKind::Struct(nominal)
                | TyKind::Enum(nominal)
                | TyKind::Trait(nominal)
                | TyKind::NativeObject(nominal) => {
                    if matches!((ty).kind(), TyKind::Struct(_) | TyKind::Enum(_)) {
                        roots.insert(ty.clone());
                    }
                    pending.extend(&nominal.arguments);
                    pending.extend(nominal.associated_types.values());
                }
                TyKind::Tuple(items) => pending.extend(items),
                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                TyKind::Array(target) | TyKind::Range(target, _) => pending.push(target),

                TyKind::Builtin(_) | TyKind::Host(_) => {}
                TyKind::Parameter(_)
                | TyKind::SelfType(_)
                | TyKind::Projection { .. }
                | TyKind::Infer(_)
                | TyKind::Unknown
                | TyKind::Error => {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
            }
        }
    }
    let mut roots = roots.into_iter().collect::<Vec<_>>();
    let mut failure = None;
    roots.sort_by(|left, right| {
        left.canonical_cmp(right, cancel).unwrap_or_else(|error| {
            failure = Some(error);
            Ordering::Equal
        })
    });
    if let Some(error) = failure {
        return Err(match error {
            TypeTransformError::Cancelled => DefinitionReferenceError::Cancelled,
            _ => DefinitionReferenceError::InvalidContract,
        });
    }

    Ok(roots)
}
