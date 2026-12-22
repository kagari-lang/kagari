use crate::{
    function::MirModule,
    instruction::{CallTarget, Instruction},
    verify::{Context, MirVerificationError, MirVerificationErrorKind as Error},
};
use kagari_exec::{
    declarations::verify::validate_native_declarations,
    exec_types::{
        inherent::{InherentMethods, native_signatures_match},
        named::verify::{self as named_verify, NamedDeclarationIndex},
        verify::{self as abi_verify, private_types},
    },
    host, layout,
    layout::{
        EnumLayout, LayoutIndex, LayoutValidationError, StructLayout, validate_struct_layouts,
    },
};
use std::iter;

pub(super) struct ModuleIndex<'a> {
    pub module: &'a MirModule,
    pub named: NamedDeclarationIndex<'a>,
    pub inherent: InherentMethods<'a>,
    pub structures: LayoutIndex<'a, StructLayout>,
    pub enumerations: LayoutIndex<'a, EnumLayout>,
}

pub(super) fn verify<'a>(
    module: &'a MirModule,
    context: Context<'_>,
) -> Result<ModuleIndex<'a>, MirVerificationError> {
    host::validate(
        &module.external_types,
        &module.abi.public_items,
        &module.structures,
        &module.enumerations,
        context.cancel,
    )
    .map_err(|error| {
        context.error(match error {
            LayoutValidationError::Cancelled => Error::Cancelled,
            _ => Error::InvalidHostInterface,
        })
    })?;
    if !host::references_present(
        &module.external_types,
        module
            .abi
            .native_declarations
            .iter()
            .flat_map(|declaration| {
                declaration
                    .function
                    .signature
                    .params
                    .iter()
                    .map(|param| &param.ty)
                    .chain(iter::once(&declaration.function.signature.return_type))
            })
            .chain(module.native_targets.iter().flat_map(|import| {
                import
                    .signature
                    .params
                    .iter()
                    .chain(iter::once(&import.signature.result))
            }))
            .chain(module.functions.iter().flat_map(|function| {
                function
                    .semantic
                    .params
                    .values()
                    .chain(function.semantic.result.iter())
                    .chain(function.semantic.locals.values())
                    .chain(function.semantic.registers.values())
            }))
            .chain(
                module
                    .functions
                    .iter()
                    .flat_map(|function| &function.blocks)
                    .flat_map(|block| &block.instructions)
                    .filter_map(|instruction| match instruction {
                        Instruction::Call {
                            callee: CallTarget::Native(import),
                            ..
                        } => Some(import),
                        _ => None,
                    })
                    .flat_map(|import| {
                        import
                            .signature
                            .params
                            .iter()
                            .chain(iter::once(&import.signature.result))
                    }),
            ),
        context.cancel,
    )
    .map_err(|_| context.error(Error::Cancelled))?
    {
        return Err(context.error(Error::InvalidHostInterface));
    }
    let inherent = abi_verify::validate(&module.abi.public_items, &module.identity, context.cancel)
        .map_err(|error| {
            context.error(match error {
                LayoutValidationError::Cancelled => Error::Cancelled,
                _ => Error::InvalidPublicAbi,
            })
        })?;
    let named = named_verify::validate(
        &module.abi.named_declarations,
        &module.abi.public_items,
        &module.identity,
        context.cancel,
    )
    .map_err(|error| {
        context.error(match error {
            LayoutValidationError::Cancelled => Error::Cancelled,
            LayoutValidationError::Limit { resource, limit } => Error::Limit { resource, limit },
            LayoutValidationError::Invalid => Error::InvalidPublicAbi,
        })
    })?;
    private_types::validate(
        &module.abi.private_types,
        &module.abi.public_items,
        &module.identity,
        &module.structures,
        &module.enumerations,
        context.cancel,
    )
    .map_err(|error| {
        context.error(match error {
            LayoutValidationError::Cancelled => Error::Cancelled,
            LayoutValidationError::Limit { resource, limit } => Error::Limit { resource, limit },
            LayoutValidationError::Invalid => Error::InvalidPublicAbi,
        })
    })?;
    validate_native_declarations(
        &module.abi.native_declarations,
        &module.identity,
        context.cancel,
    )
    .map_err(|_| context.error(Error::InvalidPublicAbi))?;
    if !native_signatures_match(&module.abi.public_items, &module.abi.native_declarations) {
        return Err(context.error(Error::InvalidPublicAbi));
    }
    abi_verify::validate_trait_contracts(
        &module.abi.trait_contracts,
        &module.abi.public_items,
        &module.identity,
        context.cancel,
    )
    .map_err(|error| {
        context.error(match error {
            LayoutValidationError::Cancelled => Error::Cancelled,
            _ => Error::InvalidPublicAbi,
        })
    })?;

    if !layout::local_struct_abi_matches(
        &module.structures,
        &module.identity,
        &module.abi.public_items,
        context.cancel,
    )
    .map_err(|_| context.error(Error::Cancelled))?
    {
        return Err(context.error(Error::InvalidStructLayout));
    }
    if !layout::local_enum_abi_matches(
        &module.enumerations,
        &module.identity,
        &module.abi.public_items,
        context.cancel,
    )
    .map_err(|_| context.error(Error::Cancelled))?
    {
        return Err(context.error(Error::InvalidEnumLayout));
    }
    let structures =
        validate_struct_layouts(&module.structures, context.cancel).map_err(|error| {
            context.error(match error {
                LayoutValidationError::Invalid => Error::InvalidStructLayout,
                LayoutValidationError::Limit { resource, limit } => {
                    Error::Limit { resource, limit }
                }
                LayoutValidationError::Cancelled => Error::Cancelled,
            })
        })?;
    let enumerations = layout::validate_enum_layouts(
        &module.enumerations,
        &structures,
        context.cancel,
    )
    .map_err(|error| {
        context.error(match error {
            LayoutValidationError::Invalid => Error::InvalidEnumLayout,
            LayoutValidationError::Limit { resource, limit } => Error::Limit { resource, limit },
            LayoutValidationError::Cancelled => Error::Cancelled,
        })
    })?;
    Ok(ModuleIndex {
        module,
        named,
        inherent,
        structures,
        enumerations,
    })
}
