//! Convert specialization keys into artifact-independent executable applications.
use super::{Instance, MirLoweringOptions, instantiate, unresolved_type};
use crate::source::lower::MirLoweringError;
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::exec_types::{ConcreteFunctionIdentity, GeneratedEntry};
use kagari_sema::aggregates::CatalogView;
use kagari_types::ty::Ty;

use std::sync::Arc;

/// Checked source arguments remain local to specialization planning. They are
/// converted only when a concrete MIR identity is emitted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::source::lower) struct InstanceKey {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    pub generated: Option<Arc<GeneratedEntry>>,
}

impl Instance {
    pub(in crate::source::lower) fn is_future_body(&self) -> bool {
        self.key
            .generated
            .as_deref()
            .is_some_and(GeneratedEntry::is_future_body)
    }

    pub(in crate::source::lower) fn lower(
        &self,
        catalog: &CatalogView<'_>,
        options: &MirLoweringOptions,
        span: Span,
    ) -> Result<ConcreteFunctionIdentity, MirLoweringError> {
        if self
            .key
            .generated
            .as_deref()
            .is_some_and(|entry| !matches!(entry, GeneratedEntry::RelocatedLocal { .. }))
        {
            return Ok(ConcreteFunctionIdentity {
                declaration: self.key.declaration.clone(),
                arguments: Vec::new(),
                generated: self.key.generated.clone(),
            });
        }
        let mut remaining = options.max_type_nodes;
        let arguments = self
            .key
            .arguments
            .iter()
            .map(|argument| {
                let argument = instantiate(argument, None, options, &mut remaining, 0, span)?;
                if !argument.is_concrete() {
                    return Err(unresolved_type(&argument, span));
                }
                Ok(catalog.canonical_value_type(&argument))
            })
            .collect::<Result<_, _>>()?;
        Ok(ConcreteFunctionIdentity {
            generated: self.key.generated.clone(),
            declaration: self.key.declaration.clone(),
            arguments,
        })
    }
}
