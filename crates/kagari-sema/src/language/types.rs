//! Frontend interpretation of language constructors and nominal Native interfaces.

use crate::{
    DiagnosticBuffer,
    aggregates::CatalogView,
    analysis::error::AnalysisError,
    declarations::{DeclarationId, Declarations},
    language::native,
    resolver::resolved::ResolvedName,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::{
    hir::item::{Item, Module},
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    declaration::DeclarationError,
    language::{binding, constructors::NativeTypeConstructor},
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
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

fn validate_ranges(
    module: &ModuleIdentity,
    cancel: &CancellationToken,
    valid: impl Fn(RangeKind, &DefinitionId) -> bool,
) -> Result<(), AnalysisError> {
    if module != binding::range_declaration(RangeKind::Full).module() {
        return Ok(());
    }
    for kind in RangeKind::ALL {
        cancel.check()?;
        if !valid(kind, &binding::range_declaration(kind)) {
            return Err(DeclarationError(format!(
                "invalid language constructor declaration shape for core::ops::{}",
                kind.name()
            ))
            .into());
        }
    }
    Ok(())
}

/// Require the complete set of declarations when binding a source snapshot.
pub(crate) fn validate_range_headers(
    lowered: &LoweredModule,
    declarations: &Declarations,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    validate_ranges(lowered.source.module_identity(), cancel, |kind, owner| {
        valid_range_header(&lowered.module, declarations, kind, owner)
    })
}

fn valid_range_header(
    module: &Module,
    declarations: &Declarations,
    kind: RangeKind,
    owner: &DefinitionId,
) -> bool {
    let Some(ResolvedName::Struct(id)) = declarations.definition_target(owner) else {
        return false;
    };
    let item = &module.headers.structs[id.index()];
    if !item.is_value || item.visibility != Visibility::Public || !item.bounds.is_empty() {
        return false;
    }
    if kind == RangeKind::Full {
        return item.generic_params.is_empty() && item.fields.is_empty();
    }
    let [parameter] = item.generic_params.as_slice() else {
        return false;
    };
    let parameter = module.headers.generic_parameter(*parameter);
    let names = kind
        .has_start()
        .then_some("start")
        .into_iter()
        .chain(kind.has_end().then_some("end"));
    parameter.bounds.is_empty()
        && item.fields.len() == usize::from(kind.has_start()) + usize::from(kind.has_end())
        && item.fields.iter().zip(names).all(|(field, name)| {
            field.visibility == Visibility::Public
                && field.writeability.is_val()
                && module.field_binding_span(field.id).is_some()
                && matches!(declarations.field(field.id).map(|field| &field.id),
                    Some(DeclarationId::Definition(id))
                        if Some(id) == declarations.member(owner, DefinitionKind::Field, name, 0))
        })
}

/// Compare owner-qualified binders only after resolving imports and expanding aliases.
pub(crate) fn validate_range_types(
    module: &ModuleIdentity,
    aggregates: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    validate_ranges(module, cancel, |kind, owner| {
        if kind == RangeKind::Full {
            return true;
        }
        let Some(range) = aggregates.structure(owner) else {
            return false;
        };
        let [parameter] = range.generic_params.as_slice() else {
            return false;
        };
        range.fields.iter().all(
            |field| matches!(field.ty.kind(), TyKind::Parameter(id) if id == &parameter.identity),
        )
    })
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
}

impl TypeConstructor {
    pub(crate) fn declaration(declaration: DefinitionId, arity: usize) -> Option<Self> {
        let kind = declaration.kind()?;
        Some(match kind {
            DefinitionKind::HostType => Self::Host(declaration),
            DefinitionKind::NativeType => {
                match NativeTypeConstructor::from_definition(&declaration) {
                    Some(NativeTypeConstructor::String) => Self::String,

                    None => Self::Native { declaration, arity },
                }
            }
            _ => return None,
        })
    }

    pub(crate) fn arity(&self) -> usize {
        match self {
            Self::Native { arity, .. } => *arity,
            Self::Host(_) | Self::String => 0,
        }
    }

    /// Applies language semantics without granting executable representation or access.
    pub(crate) fn apply(self, arguments: &[Ty]) -> Option<Ty> {
        if arguments.len() != self.arity() {
            return None;
        }

        Some(match self {
            Self::Native { declaration, .. } => Ty::native_object(NominalTy {
                declaration,
                arguments: arguments.to_vec(),
                associated_types: Default::default(),
            }),
            Self::Host(declaration) => Ty::host(declaration),
            Self::String => Ty::builtin(BuiltinType::String),
        })
    }
}
