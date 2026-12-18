use crate::{
    function::MirModule,
    instruction::{CallTarget, ConstructionTarget as MirConstruction, Instruction},
    program::ProgramErrorKind,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::{
    declarations::{
        TraitDef, TypeDef, TypeDefKind, applications::ApplicationValidator,
        native::NativeStorageLayout,
    },
    exec_types::{
        applications::{
            validate_declarations, validate_layouts, validate_native_declaration, validate_slots,
            validate_types,
        },
        proofs::ProofCatalog,
    },
    layout::definition::{FieldProof, application_bounds_hold, enum_matches, struct_matches},
};
use kagari_types::ty::{Ty, TyKind, substitution::TypeTransformError};

/// Discharge local and imported layout bounds and projections in the using scope.
pub(super) fn verify_members<'a>(
    module: &MirModule,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
    definition: impl Fn(&DefinitionId) -> Option<&'a TypeDef>,
) -> Result<(), ProgramErrorKind> {
    let proof = FieldProof::Linked(catalog);
    let resolve = |id: &DefinitionId, arguments: &[Ty]| {
        let ty = definition(id).ok_or(TypeTransformError::InvalidContract)?;
        if !application_bounds_hold(id, arguments, ty, catalog, cancel)? {
            return Err(TypeTransformError::InvalidContract);
        }
        Ok(ty)
    };
    let check =
        |result, id: &DefinitionId, mismatch: fn(DefinitionId) -> ProgramErrorKind| match result {
            Ok(true) => Ok(()),
            Err(TypeTransformError::Cancelled) => Err(ProgramErrorKind::Cancelled),
            _ => Err(mismatch(id.clone())),
        };
    for layout in &module.structures {
        check(
            resolve(&layout.declaration, &layout.arguments)
                .and_then(|ty| struct_matches(layout, ty, proof, cancel)),
            &layout.declaration,
            ProgramErrorKind::StructContract,
        )?;
    }
    for layout in &module.enumerations {
        check(
            resolve(&layout.declaration, &layout.arguments)
                .and_then(|ty| enum_matches(layout, ty, proof, cancel)),
            &layout.declaration,
            ProgramErrorKind::EnumContract,
        )?;
    }
    Ok(())
}

pub(super) fn validate<'a>(
    module: &MirModule,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
    lookup: impl Fn(&DefinitionId) -> Option<&'a TraitDef>,
    nominal: impl Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
) -> Result<(), TypeTransformError> {
    let validator = ApplicationValidator::new(cancel, Some(catalog), lookup, &nominal);
    validate_declarations(
        &validator,
        &module.identity,
        &module.abi.public_items,
        &module.abi.trait_contracts,
        &module.abi.private_types,
        &module.abi.named_declarations,
        cancel,
    )?;
    for declaration in &module.abi.native_declarations {
        validate_native_declaration(&validator, declaration, cancel)?;
    }
    for import in module.native_applications() {
        validator.types(&import.instance.arguments)?;
        validate_types(&validator, &import.signature.params, cancel)?;
        validate_types(&validator, [&import.signature.result], cancel)?;
        validator.bounds(&import.requirements)?;
        for call in &import.callables {
            validator.types(&call.instance.arguments)?;
            validator.validate_type(&call.requirement.receiver)?;
            validator.trait_application(&call.requirement.interface)?;
            validator.types(&call.requirement.arguments)?;
            validate_types(&validator, &call.signature.params, cancel)?;
            validate_types(&validator, [&call.signature.result], cancel)?;
        }
    }
    validate_layouts(&validator, &module.structures, &module.enumerations, cancel)?;
    for instance in &module.interface_instances {
        validator.types(&instance.arguments)?;
    }
    for function in &module.functions {
        validator.types(&function.instance.arguments)?;
        validate_slots(&validator, &function.semantic, cancel)?;
        for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            match instruction {
                Instruction::Await { future, .. } | Instruction::MakeFuture { future, .. } => {
                    validator.validate_type(future)?;
                    let TyKind::NativeObject(future) = future.kind() else {
                        return Err(TypeTransformError::InvalidContract);
                    };
                    let valid = match nominal(&future.declaration) {
                        Some((TypeDefKind::NativeStorage(NativeStorageLayout::Future), 1)) => true,
                        Some((TypeDefKind::NativeStorage(NativeStorageLayout::Task), 1)) => {
                            matches!(instruction, Instruction::Await { .. })
                        }
                        _ => false,
                    };
                    if !valid {
                        return Err(TypeTransformError::InvalidContract);
                    }
                }
                Instruction::MakeArray { element, .. }
                | Instruction::RepeatArray { element, .. } => validator.validate_type(element)?,
                Instruction::MakeRange { ty, .. } => validator.validate_type(ty)?,
                Instruction::UpcastInterface { source, target, .. } => {
                    validator.trait_application(source)?;
                    validator.trait_application(target)?;
                }
                Instruction::MakeInterface {
                    target: MirConstruction::Declared { arguments, .. },
                    ..
                } => validator.types(arguments)?,
                Instruction::MakeStruct { structure, .. } => {
                    validator.nominal_arguments(structure)?
                }
                Instruction::MakeEnum { enumeration, .. }
                | Instruction::TestEnumVariant { enumeration, .. }
                | Instruction::ReadEnumPayload { enumeration, .. } => {
                    validator.nominal_arguments(enumeration)?
                }
                Instruction::ReadAggregateField { field, .. }
                | Instruction::WriteAggregateField { field, .. } => {
                    validator.nominal_arguments(&field.owner)?
                }
                Instruction::Call {
                    callee: CallTarget::SourceFunction(contract),
                    ..
                } => validator.types(&contract.arguments)?,
                Instruction::Call {
                    callee: CallTarget::InterfaceMethod(contract),
                    ..
                } => validator.trait_application(&contract.interface)?,
                _ => {}
            }
        }
    }
    Ok(())
}
