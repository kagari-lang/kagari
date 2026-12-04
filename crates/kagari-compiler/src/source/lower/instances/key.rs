//! Convert specialization keys into artifact-independent executable applications.
use super::{Instance, MirLoweringOptions, instantiate, unresolved_type};
use crate::source::lower::MirLoweringError;
use kagari_common::{identity::definition::DefinitionId, span::Span};
use kagari_contract::types::{ConcreteFunctionIdentity, GeneratedEntry};
use kagari_hir::{
    aggregates::AggregateCatalog,
    types::{TypeId, semantic::lower_type},
};

use std::sync::Arc;

/// Checked source arguments remain local to specialization planning. They are
/// converted only when a concrete MIR identity is emitted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::source::lower) struct InstanceKey {
    pub declaration: DefinitionId,
    pub arguments: Vec<TypeId>,
    pub generated: Option<Arc<GeneratedEntry>>,
}

impl InstanceKey {
    fn argument_owner(&self) -> Option<&DefinitionId> {
        match self.generated.as_deref() {
            Some(GeneratedEntry::RelocatedLocal { authored }) => Some(authored),
            None => Some(&self.declaration),
            _ => None,
        }
    }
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
        catalog: &AggregateCatalog,
        options: &MirLoweringOptions,
        span: Span,
    ) -> Result<ConcreteFunctionIdentity, MirLoweringError> {
        let Some(owner) = self.key.argument_owner() else {
            return Ok(ConcreteFunctionIdentity {
                declaration: self.key.declaration.clone(),
                arguments: Vec::new(),
                generated: self.key.generated.clone(),
            });
        };
        let mut remaining = options.max_type_nodes;
        let arguments = self
            .key
            .arguments
            .iter()
            .filter(|argument| !is_own_template_argument(owner, argument))
            .map(|argument| {
                let argument = instantiate(argument, None, options, &mut remaining, 0, span)?;
                if !argument.is_concrete() {
                    return Err(unresolved_type(&argument, span));
                }
                Ok(lower_type(&catalog.canonical_value_type(&argument)))
            })
            .collect::<Result<_, _>>()?;
        Ok(ConcreteFunctionIdentity {
            generated: self.key.generated.clone(),
            declaration: self.key.declaration.clone(),
            arguments,
        })
    }
}

fn is_own_template_argument(declaration: &DefinitionId, argument: &TypeId) -> bool {
    matches!(argument, TypeId::Generic(parameter) if parameter.owner.authored().is_some_and(|owner| owner.contains(declaration)))
}
