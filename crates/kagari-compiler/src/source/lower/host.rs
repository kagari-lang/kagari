use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, ModuleLoweringInputs},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::host as module_host;

use kagari_exec::declarations::TypeDeclaration;
use kagari_mir::{function::MirModule, instruction::Instruction};
use std::{
    collections::{BTreeMap, BTreeSet},
    iter,
};

pub(super) fn collect(
    inputs: &ModuleLoweringInputs<'_>,
    roots: &BTreeSet<DefinitionId>,
    mir: &MirModule,
    cancel: &CancellationToken,
) -> Result<Vec<TypeDeclaration>, MirLoweringError> {
    let mut pending: Vec<_> = roots.iter().cloned().collect();
    pending.extend(
        module_host::references(
            &mir.abi.public_items,
            &mir.structures,
            &mir.enumerations,
            cancel,
        )
        .map_err(|_| MirLoweringError::Cancelled)?,
    );
    let signatures = mir.abi.native_declarations.iter().flat_map(|decl| {
        decl.function
            .signature
            .params
            .iter()
            .map(|param| &param.ty)
            .chain(iter::once(&decl.function.signature.return_type))
    });

    let slots = mir.functions.iter().flat_map(|function| {
        function
            .semantic
            .params
            .values()
            .chain(function.semantic.result.iter())
            .chain(function.semantic.locals.values())
            .chain(function.semantic.registers.values())
    });
    pending.extend(
        module_host::type_references(signatures.chain(slots), cancel)
            .map_err(|_| MirLoweringError::Cancelled)?,
    );

    for import in mir.native_applications() {
        cancel.check().map_err(|_| MirLoweringError::Cancelled)?;

        pending.extend(
            module_host::type_references(
                import
                    .signature
                    .params
                    .iter()
                    .chain(iter::once(&import.signature.result)),
                cancel,
            )
            .map_err(|_| MirLoweringError::Cancelled)?,
        );
    }

    let instructions = mir
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|b| &b.instructions);

    for instruction in instructions {
        cancel.check().map_err(|_| MirLoweringError::Cancelled)?;
        if let Instruction::HostGetField { field, .. } | Instruction::HostSetField { field, .. } =
            instruction
        {
            pending.push(field.owner().clone());
        }
    }
    schema_closure(inputs.compilation, pending, cancel)
}

fn schema_closure(
    compilation: &CheckedCompilation<'_>,
    mut pending: Vec<DefinitionId>,
    cancel: &CancellationToken,
) -> Result<Vec<TypeDeclaration>, MirLoweringError> {
    let mut shared = BTreeMap::new();
    while let Some(id) = pending.pop() {
        cancel.check().map_err(|_| MirLoweringError::Cancelled)?;
        if shared.contains_key(&id) {
            continue;
        }
        let declaration = id.clone();
        let schema = compilation.module(declaration.module()).and_then(|module| {
            module
                .registered_host_schemas()
                .iter()
                .find(|ty| ty.declaration == id)
        });
        if let Some(schema) = schema {
            // Common schemas remain the semantic owner, including recursive members.
            // Only external identities enter this closure, not ordinary record nominals.
            for field in &schema.definition.fields {
                pending.extend(
                    module_host::type_references([&field.ty], cancel)
                        .map_err(|_| MirLoweringError::Cancelled)?,
                );
            }
            shared.insert(id, schema.clone());
            continue;
        }
        return Err(MirLoweringError::MissingHostDeclaration(
            declaration.clone(),
        ));
    }
    // IDs deduplicate the closure, but allocation history must not order emitted contracts.
    cancel.check().map_err(|_| MirLoweringError::Cancelled)?;
    let mut shared: Vec<_> = shared.into_values().collect();
    shared.sort_by(|left, right| left.declaration.cmp(&right.declaration));
    Ok(shared)
}
