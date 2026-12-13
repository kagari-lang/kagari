//! Frontend interpretation of language constructors and nominal Native interfaces.

use crate::{
    DiagnosticBuffer, analysis::error::AnalysisError, declarations::Declarations, language::native,
    resolver::resolved::ResolvedName,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::hir::item::{Item, Module};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    declaration::DeclarationError,
    language::constructors::NativeTypeConstructor,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

/// Inspect the collected identity (including kind and occurrence), not a candidate
/// reconstructed from a spelling or selected by a producer.
pub(crate) fn validate_constructors(
    module: &Module,
    declarations: &Declarations,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    for item in &module.headers.native_types {
        cancel.check()?;
        if item.is_host
            && let Some(first) = item.generic_params.first()
        {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::GenericHostType {
                    name: item.name.clone(),
                })
                .with_span(module.generic_parameter_site(*first).full),
            );
        }
        let owner = declarations
            .definition(ResolvedName::NativeType(item.id))
            .expect("collected native declaration");
        let constructor = if item.is_host {
            NativeTypeConstructor::reserved_name(owner.module(), &item.name)
        } else {
            NativeTypeConstructor::from_definition(owner)
        };
        let Some(constructor) = constructor else {
            if !item.is_host {
                let arity = native::storage_arity(owner);
                if item.generic_params.len() != arity.unwrap_or(0)
                    || (arity.is_some()
                        && (!item.fields.is_empty()
                            || !item.bounds.is_empty()
                            || !item.trait_bounds.is_empty()
                            || item.generic_params.iter().any(|id| {
                                !module.headers.generic_parameter(*id).bounds.is_empty()
                            })))
                {
                    let span = item.generic_params.first().map_or_else(
                        || module.item_site(Item::NativeType(item.id)).name_or_full(),
                        |id| module.generic_parameter_site(*id).full,
                    );
                    diagnostics.push(native::invalid(&item.name).with_span(span));
                }
            }
            continue;
        };
        if item.is_host
            || item.visibility != Visibility::Public
            || item.generic_params.len() != constructor.arity()
            || !item.fields.is_empty()
            || !item.bounds.is_empty()
            || !item.trait_bounds.is_empty()
            || item
                .generic_params
                .iter()
                .any(|id| !module.headers.generic_parameter(*id).bounds.is_empty())
        {
            return Err(DeclarationError(format!(
                "invalid language constructor declaration shape for {}",
                item.name
            ))
            .into());
        }
    }
    Ok(())
}

/// Checked constructor identity, independent of registration storage/layout policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TypeConstructor {
    Native {
        declaration: DefinitionId,
        arity: usize,
    },
    Host(DefinitionId),
    String,
    Range(RangeKind),
}

impl TypeConstructor {
    pub(crate) fn declaration(declaration: DefinitionId, arity: usize) -> Option<Self> {
        let kind = declaration.kind()?;
        Some(match kind {
            DefinitionKind::HostType => Self::Host(declaration),
            DefinitionKind::NativeType => {
                match NativeTypeConstructor::from_definition(&declaration) {
                    Some(NativeTypeConstructor::String) => Self::String,
                    Some(NativeTypeConstructor::Range(kind)) => Self::Range(kind),
                    None => Self::Native { declaration, arity },
                }
            }
            _ => return None,
        })
    }

    pub(crate) fn arity(&self) -> usize {
        match self {
            Self::Native { arity, .. } => *arity,
            Self::Host(_) | Self::String | Self::Range(RangeKind::Full) => 0,
            Self::Range(_) => 1,
        }
    }

    /// Applies language semantics without granting executable representation or access.
    pub(crate) fn apply(self, arguments: &[Ty]) -> Option<Ty> {
        if arguments.len() != self.arity() {
            return None;
        }
        let first = || Box::new(arguments[0].clone());
        Some(match self {
            Self::Native { declaration, .. } => Ty::native_object(NominalTy {
                declaration,
                arguments: arguments.to_vec(),
                associated_types: Default::default(),
            }),
            Self::Host(declaration) => Ty::host(declaration),
            Self::String => Ty::builtin(BuiltinType::String),
            Self::Range(RangeKind::Full) => {
                Ty::range(Box::new(Ty::builtin(BuiltinType::Unit)), RangeKind::Full)
            }
            Self::Range(kind) => Ty::range(first(), kind),
        })
    }
}
