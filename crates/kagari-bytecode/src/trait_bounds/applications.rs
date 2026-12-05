use crate::{
    instruction::{BytecodeInstruction, CallTarget, ConstructionTarget as BytecodeConstruction},
    module::BytecodeModule,
    trait_bounds::contract,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    call_contracts::witness::OperationWitness,
    declarations::applications::ApplicationValidator,
    exec_types::{
        PublicItem,
        applications::{
            validate_declarations, validate_function, validate_layouts, validate_slots,
            validate_types,
        },
        named::{NamedContract, origins},
        proofs::ProofCatalog,
        type_contract,
    },
};
use kagari_types::ty::substitution::TypeTransformError;

pub(super) fn validate(
    catalog: &ProofCatalog<'_>,
    module: &BytecodeModule,
    closure: &[&BytecodeModule],
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    origins::validate(
        catalog,
        &module.function_origins,
        &module.identity,
        cancel,
        module.functions.iter().filter_map(|function| {
            Some((function.identity.as_ref()?, &function.metadata.semantic))
        }),
        |id| {
            closure
                .iter()
                .flat_map(|module| &module.named_declarations)
                .find(|record| record.declaration == id)
        },
    )?;
    // A selected inherited body cannot also be an authored implementation override.
    for table in module.public_items.iter().filter_map(|item| match item {
        PublicItem::InterfaceTable(table) => Some(table),
        _ => None,
    }) {
        for origin in &table.method_origins {
            if closure
                .iter()
                .flat_map(|owner| &owner.named_declarations)
                .any(|record| record.declaration == origin.placement)
            {
                return Err(TypeTransformError::InvalidContract);
            }
            let authored = closure
                .iter()
                .flat_map(|owner| &owner.named_declarations)
                .find(|record| record.declaration == origin.authored)
                .ok_or(TypeTransformError::InvalidContract)?;
            if !matches!(authored.contract, NamedContract::Function(_)) {
                return Err(TypeTransformError::InvalidContract);
            }
        }
    }
    let validator = ApplicationValidator::new(
        cancel,
        |id| contract(id, closure),
        |id| {
            closure.iter().find_map(|owner| {
                type_contract(&owner.identity, &owner.public_items, id)
                    .or_else(|| {
                        owner
                            .private_types
                            .iter()
                            .find(|record| &record.declaration == id)
                            .map(|record| &record.definition)
                    })
                    .map(|record| (record.kind, record.generic_params.len()))
            })
        },
    );
    validate_declarations(
        &validator,
        &module.public_items,
        &module.trait_contracts,
        &module.private_types,
        &module.named_declarations,
        cancel,
    )?;
    for declaration in &module.native_declarations {
        validate_function(&validator, &declaration.function, cancel)?;
        for required in &declaration.callable_requirements {
            validator.validate_type(&required.receiver)?;
            validator.trait_application(&required.interface)?;
            validator.types(&required.arguments)?;
        }
    }
    for import in &module.native_imports {
        validator.types(&import.instance.arguments)?;
        validate_types(&validator, &import.signature.params, cancel)?;
        validate_types(&validator, [&import.signature.result], cancel)?;
        validator.bounds(&import.requirements)?;
        for operation in import.callables.iter().flat_map(OperationWitness::walk) {
            let required = operation.requirement();
            validator.validate_type(&required.receiver)?;
            validator.trait_application(&required.interface)?;
            validator.types(&required.arguments)?;
            let OperationWitness::Selected(call) = operation else {
                continue;
            };
            validator.types(&call.instance.arguments)?;
            validator.validate_type(&call.requirement.receiver)?;
            validator.trait_application(&call.requirement.interface)?;
            validator.types(&call.requirement.arguments)?;
            validate_types(&validator, &call.signature.params, cancel)?;
            validate_types(&validator, [&call.signature.result], cancel)?;
        }
    }
    validate_layouts(&validator, &module.structures, &module.enumerations, cancel)?;
    for table in &module.interface_tables {
        validator.types(&table.arguments)?;
        for slot in &table.methods {
            validator.types(&slot.arguments)?;
        }
        for parent in &table.parents {
            validator.trait_application(&parent.interface)?;
            validator.types(&parent.implementation.arguments)?;
        }
    }
    for record in &module.function_table {
        if let Some(identity) = &record.identity {
            validator.types(&identity.arguments)?;
        }
    }
    for function in &module.functions {
        if let Some(identity) = &function.identity {
            validator.types(&identity.arguments)?;
        }
        validate_slots(&validator, &function.metadata.semantic, cancel)?;
        for instruction in &function.instructions {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if let Some(arguments) = instruction.layout_arguments() {
                validator.types(arguments)?;
            }
            match instruction {
                BytecodeInstruction::Call {
                    callee: CallTarget::Shared { contract, .. },
                    ..
                } => {
                    validator.types(&contract.instance.arguments)?;
                    validator.types(&contract.arguments)?;
                    validate_types(&validator, &contract.signature.params, cancel)?;
                    validate_types(&validator, [&contract.signature.result], cancel)?;
                    for operation in contract.operations.iter().flat_map(OperationWitness::walk) {
                        let required = operation.requirement();
                        validator.validate_type(&required.receiver)?;
                        validator.trait_application(&required.interface)?;
                        validator.types(&required.arguments)?;
                    }
                }
                BytecodeInstruction::MakeInterface { target, .. } => match target {
                    BytecodeConstruction::Declared { arguments, .. } => {
                        validator.types(arguments)?
                    }
                    BytecodeConstruction::Bound(required) => {
                        validator.validate_type(&required.receiver)?;
                        validator.trait_application(&required.interface)?;
                    }
                },
                BytecodeInstruction::MakeArray { element, .. }
                | BytecodeInstruction::RepeatArray { element, .. } => {
                    validator.validate_type(element)?
                }
                BytecodeInstruction::MakeFuture { future: ty, .. }
                | BytecodeInstruction::Await { future: ty, .. }
                | BytecodeInstruction::MakeRange { ty, .. } => validator.validate_type(ty)?,
                BytecodeInstruction::UpcastInterface { source, target, .. } => {
                    validator.trait_application(source)?;
                    validator.trait_application(target)?;
                }
                BytecodeInstruction::Call {
                    callee: CallTarget::InterfaceMethod { contract, .. },
                    ..
                } => {
                    validator.trait_application(&contract.interface)?;
                    validator.types(&contract.arguments)?;
                    for fact in &contract.normalizations {
                        validator.validate_type(&fact.source)?;
                        validator.validate_type(&fact.result)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
