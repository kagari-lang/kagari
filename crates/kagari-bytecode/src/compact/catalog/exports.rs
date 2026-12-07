use crate::compact::{
    catalog::{check, declarations::Facts, graph::Graph, reference_error, require, type_error},
    verify::VerifyError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    exec_types::proofs::ProofCatalog,
    exports::{
        entry_function_matches, public_function_matches, public_generic_function_matches,
        type_validation::{TypeExportModule, TypeExportValidator},
    },
};
use std::collections::HashMap;

pub(super) fn verify(
    graph: &Graph<'_>,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let program = graph.program;
    let exports = &program.exports;
    graph.references(exports, program.root.index(), cancel)?;
    let mut bindings = HashMap::new();
    for body in &program.functions {
        check(cancel)?;
        if body.identity.arguments.is_empty() && body.identity.named_declaration().is_some() {
            require(
                bindings.insert(&body.identity.declaration, body).is_none(),
                "duplicate export body",
            )?;
        }
    }
    for (owner, namespace) in &exports.namespaces {
        check(cancel)?;
        let accessor = graph.owner(owner)?;
        for target in namespace.modules.values() {
            check(cancel)?;
            require(
                graph.scope(accessor).contains(&graph.owner(target)?),
                "export module alias outside its dependency scope",
            )?;
        }
        for target in namespace.functions.values() {
            check(cancel)?;
            graph.declaration(target, accessor)?;
        }
        for target in namespace.types.values() {
            graph.references(target, accessor, cancel)?;
        }
    }
    let types = TypeExportValidator::new(
        program.modules.iter().map(|module| TypeExportModule {
            identity: &module.identity,
            public_items: &module.contract.public_items,
            private_types: &module.contract.private_types,
            structures: &module.structures,
        }),
        catalog,
        cancel,
    )
    .map_err(type_error)?;
    let mut checked_functions = HashMap::new();
    let mut type_error_result = None;
    let result = exports.validate(
        &program.modules[program.root.index()].identity,
        cancel,
        |id, entry| {
            *checked_functions
                .entry((id.clone(), entry))
                .or_insert_with(|| {
                    let Ok(index) = graph.owner(id.module()) else {
                        return false;
                    };
                    let module = &program.modules[index];
                    let items = &module.contract.public_items;
                    if !entry
                        && graph.named(id).is_some_and(|record| {
                            public_generic_function_matches(record, &module.identity, items)
                        })
                    {
                        return true;
                    }
                    let Some(body) = bindings.get(id) else {
                        return false;
                    };
                    let facts = Facts::new(body);
                    if entry {
                        entry_function_matches(
                            id,
                            items,
                            &module.contract.native_declarations,
                            &facts,
                        )
                    } else {
                        public_function_matches(id, &module.identity, items, &facts)
                    }
                })
        },
        |export| match types.validate(export) {
            Ok(()) => true,
            Err(error) => {
                type_error_result = Some(error);
                false
            }
        },
    );
    check(cancel)?;
    if let Some(error) = type_error_result {
        return Err(type_error(error));
    }
    result.map_err(reference_error)
}
