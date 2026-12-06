//! Rebinds proven single-node type contracts to current free-function headers.

use crate::{
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    typeck::{
        ModuleSignatures,
        table::{ResolvedTypeRef, TypeTable},
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::TypeRefId,
        item::{
            Module,
            function::{Function, FunctionKind},
        },
        ty::TypeKind,
    },
};

#[derive(Debug, Default)]
pub(crate) struct CallableContracts(HashMap<DefinitionId, CallableContract>);

#[derive(Debug)]
pub(super) struct CallableContract {
    parameters: Vec<Option<ResolvedTypeRef>>,
    result: Option<ResolvedTypeRef>,
}

impl CallableContracts {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn collect(
        module: &Module,
        declarations: &Declarations,
        signatures: &ModuleSignatures,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut result = HashMap::default();
        for function in &module.headers.functions {
            cancel.check()?;
            let Some(id) = free_function(declarations, function) else {
                continue;
            };
            let read = |reference| {
                supports_replay(module, reference)
                    .then(|| signatures.signature_facts().type_ref(reference).cloned())
                    .flatten()
            };
            let contract = CallableContract {
                parameters: function.params.iter().map(|param| read(param.ty)).collect(),
                result: function.return_type.and_then(read),
            };
            if contract.result.is_some() || contract.parameters.iter().any(Option::is_some) {
                result.insert(id.clone(), contract);
            }
        }
        Ok(Self(result))
    }

    pub(super) fn get(
        &self,
        function: &Function,
        declarations: &Declarations,
    ) -> Option<&CallableContract> {
        let entry = self.0.get(free_function(declarations, function)?)?;
        (entry.parameters.len() == function.params.len()).then_some(entry)
    }
}

impl CallableContract {
    pub(super) fn parameter(&self, ordinal: usize) -> Option<&ResolvedTypeRef> {
        self.parameters.get(ordinal)?.as_ref()
    }

    pub(super) fn result(&self) -> Option<&ResolvedTypeRef> {
        self.result.as_ref()
    }
}

pub(super) fn replay<'a>(
    module: &Module,
    active: TypeRefId,
    fact: Option<&'a ResolvedTypeRef>,
    table: &mut TypeTable,
) -> Option<&'a ResolvedTypeRef> {
    let fact = fact.filter(|_| supports_replay(module, active))?;
    table.insert_type_ref(active, fact.clone());
    Some(fact)
}

fn free_function<'a>(
    declarations: &'a Declarations,
    function: &Function,
) -> Option<&'a DefinitionId> {
    (function.kind == FunctionKind::User).then_some(())?;
    declarations.definition(ResolvedName::Function(function.id))
}

fn supports_replay(module: &Module, reference: TypeRefId) -> bool {
    // Qualified names may visit projection prerequisites; compound types write
    // child facts. Both still run the checker rather than replaying only a root.
    match module.type_ref(reference).kind {
        TypeKind::Named(path) => path.single_name().is_some_and(|name| name != "Self"),
        TypeKind::Tuple(elements) => elements.is_empty(),
        _ => false,
    }
}
