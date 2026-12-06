use crate::{
    access,
    instruction::{
        BinaryOp, BytecodeInstruction, CallTarget, ConstantOperand, FieldRef, JumpTarget,
        ModuleSlot, NativeImportId, PathId, Slot, StructId,
    },
    module::{
        BytecodeFunction, BytecodeModule, CallableTarget, InterfaceMethodSlot, PathRecord,
        RootSlotLayout,
    },
    program::{BytecodeProgram, identity},
    suspension::{AwaitLiveness, FlowBudget},
    trait_bounds::{self, preparation::VerificationResources},
    verifier::operation::verify_instruction,
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    builtin_bridges::RuntimePrimitive,
    call_contracts::adapter::SharedAdapterWitness,
    contracts::{self, ContractError},
    declarations::{
        callable::CallableImplementation, host::PathAccess, verify::validate_native_declarations,
    },
    decode_limits::{MAX_INSTRUCTIONS, MAX_TABLE_RECORDS},
    exec_types::{
        GeneratedEntry, InterfaceTable, PublicItem,
        inherent::native_signatures_match,
        named::verify as named_verify,
        verify::{self, private_types},
    },
    host,
    ids::FunctionRef,
    layout::{self, LayoutValidationError, StructFieldLayout},
    operations::BinaryOp as MirBinaryOp,
    updates::limits::UpdateError,
};
use kagari_types::{
    language::operation::NativeCallableRequirement,
    ty::{
        GenericParam, Ty, TyKind,
        binder::{BinderOwner, TupleBinderRole},
        validation::concrete_type_valid,
    },
};
use std::{collections::HashSet, iter};

#[cfg(test)]
mod async_tests;
#[cfg(test)]
mod bridge_tests;
pub(crate) mod flow;
mod operation;
mod scalar;
mod statics;
mod tail;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BytecodeVerificationError {
    #[error("bytecode verification cancelled")]
    Cancelled,
    #[error("invalid executable module graph")]
    InvalidProgramGraph,
    #[error("invalid public export graph or callable target")]
    InvalidProgramExports,
    #[error("{0}")]
    UpdateEvidence(UpdateError),
    #[error("invalid struct layouts")]
    InvalidStructLayout,
    #[error("invalid enum layouts")]
    InvalidEnumLayout,
    #[error("invalid public ABI")]
    InvalidPublicAbi,
    #[error("invalid executable interface table")]
    InvalidInterfaceTable,
    #[error("invalid host path layout")]
    InvalidPathLayout,
    #[error("invalid struct {structure:?} in {function:?}")]
    InvalidStructId {
        function: FunctionRef,
        structure: StructId,
    },
    #[error("invalid host interface: {0}")]
    InvalidHostInterface(String),
    #[error("invalid host import {import:?} in {function:?}")]
    InvalidHostImport {
        function: FunctionRef,
        import: NativeImportId,
    },
    #[error("invalid operation in {function:?}: {reason}")]
    InvalidOperation {
        function: FunctionRef,
        reason: &'static str,
    },
    #[error("function table length mismatch: {functions} functions, {table} table records")]
    FunctionTableLengthMismatch { functions: usize, table: usize },
    #[error("function record mismatch for {function:?}")]
    FunctionRecordMismatch { function: FunctionRef },
    #[error("invalid function identity for {function:?}")]
    InvalidFunctionIdentity { function: FunctionRef },
    #[error("invalid GC root layout for {function:?}")]
    InvalidRootLayout { function: FunctionRef },
    #[error("metadata count mismatch in {function:?} {layout}: expected {expected}, found {found}")]
    MetadataCountMismatch {
        function: FunctionRef,
        layout: &'static str,
        expected: usize,
        found: usize,
    },
    #[error("invalid register {register:?} in {function:?}")]
    InvalidRegister {
        function: FunctionRef,
        register: Slot,
    },
    #[error("invalid module slot {slot:?} in {function:?}")]
    InvalidModuleSlot {
        function: FunctionRef,
        slot: ModuleSlot,
    },
    #[error("invalid field id {field:?} in {function:?}")]
    InvalidFieldReference {
        function: FunctionRef,
        field: FieldRef,
    },
    #[error("invalid path id {path:?} in {function:?}")]
    InvalidPathId { function: FunctionRef, path: PathId },
    #[error("write to read-only path {path:?} in {function:?}")]
    ReadOnlyPath { function: FunctionRef, path: PathId },
    #[error("invalid call target {target:?} referenced from {function:?}")]
    InvalidFunctionRef {
        function: FunctionRef,
        target: FunctionRef,
    },
    #[error("instruction in {function:?} references a missing constant")]
    MissingConstant { function: FunctionRef },
    #[error("duplicate entry in the module constant table")]
    DuplicateConstant,
    #[error("metadata in {function:?} references missing type {ty:?}")]
    MissingType {
        function: FunctionRef,
        ty: ValueType,
    },
    #[error("invalid jump target {target:?} in {function:?}")]
    InvalidJumpTarget {
        function: FunctionRef,
        target: JumpTarget,
    },
    #[error(
        "bytecode type mismatch in {function:?} {context}: expected {expected:?}, found {found:?}"
    )]
    TypeMismatch {
        function: FunctionRef,
        context: &'static str,
        expected: ValueType,
        found: ValueType,
    },
    #[error(
        "call arity mismatch in {function:?} to {target:?}: expected {expected}, found {found}"
    )]
    ArityMismatch {
        function: FunctionRef,
        target: FunctionRef,
        expected: usize,
        found: usize,
    },
    #[error("standard intrinsic signature mismatch in {function:?} for {intrinsic:?}: {reason}")]
    RuntimePrimitiveSignatureMismatch {
        function: FunctionRef,
        intrinsic: RuntimePrimitive,
        reason: &'static str,
    },
}

impl BytecodeVerificationError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "KG_BYTECODE_CANCELLED",
            Self::UpdateEvidence(_) => "KG_BYTECODE_UPDATE_EVIDENCE",
            Self::InvalidProgramExports => "KG_BYTECODE_INVALID_PROGRAM_EXPORTS",
            Self::InvalidProgramGraph => "KG_BYTECODE_INVALID_PROGRAM_GRAPH",
            Self::InvalidStructLayout => "KG_BYTECODE_INVALID_STRUCT_LAYOUT",
            Self::InvalidEnumLayout => "KG_BYTECODE_INVALID_ENUM_LAYOUT",
            Self::InvalidPublicAbi => "KG_BYTECODE_INVALID_PUBLIC_ABI",
            Self::InvalidInterfaceTable => "KG_BYTECODE_INVALID_INTERFACE_TABLE",
            Self::InvalidPathLayout => "KG_BYTECODE_INVALID_PATH_LAYOUT",
            Self::InvalidStructId { .. } => "KG_BYTECODE_INVALID_STRUCT_ID",
            Self::InvalidHostInterface(_) => "KG_BYTECODE_INVALID_HOST_INTERFACE",
            Self::InvalidHostImport { .. } => "KG_BYTECODE_INVALID_HOST_IMPORT",
            Self::InvalidOperation { .. } => "KG_BYTECODE_INVALID_OPERATION",
            Self::FunctionTableLengthMismatch { .. } => {
                "KG_BYTECODE_FUNCTION_TABLE_LENGTH_MISMATCH"
            }
            Self::FunctionRecordMismatch { .. } => "KG_BYTECODE_FUNCTION_RECORD_MISMATCH",
            Self::InvalidFunctionIdentity { .. } => "KG_BYTECODE_INVALID_FUNCTION_IDENTITY",
            Self::InvalidRootLayout { .. } => "KG_BYTECODE_INVALID_ROOT_LAYOUT",
            Self::MetadataCountMismatch { .. } => "KG_BYTECODE_METADATA_COUNT_MISMATCH",
            Self::InvalidRegister { .. } => "KG_BYTECODE_INVALID_REGISTER",
            Self::InvalidModuleSlot { .. } => "KG_BYTECODE_INVALID_MODULE_SLOT",
            Self::InvalidFieldReference { .. } => "KG_BYTECODE_INVALID_FIELD_REFERENCE",
            Self::InvalidPathId { .. } => "KG_BYTECODE_INVALID_PATH_ID",
            Self::ReadOnlyPath { .. } => "KG_BYTECODE_READ_ONLY_PATH",
            Self::InvalidFunctionRef { .. } => "KG_BYTECODE_INVALID_FUNCTION_REF",
            Self::MissingConstant { .. } => "KG_BYTECODE_MISSING_CONSTANT",
            Self::DuplicateConstant => "KG_BYTECODE_DUPLICATE_CONSTANT",
            Self::MissingType { .. } => "KG_BYTECODE_MISSING_TYPE",
            Self::InvalidJumpTarget { .. } => "KG_BYTECODE_INVALID_JUMP_TARGET",
            Self::TypeMismatch { .. } => "KG_BYTECODE_TYPE_MISMATCH",
            Self::ArityMismatch { .. } => "KG_BYTECODE_ARITY_MISMATCH",
            Self::RuntimePrimitiveSignatureMismatch { .. } => {
                "KG_BYTECODE_STANDARD_INTRINSIC_SIGNATURE_MISMATCH"
            }
        }
    }
}

/// Check an independent module with no linked dependency scope.
pub fn verify_module(
    module: &BytecodeModule,
    cancel: &CancellationToken,
) -> Result<(), BytecodeVerificationError> {
    let result = verify_module_inner(module, cancel);
    cancel
        .check()
        .map_err(|_| BytecodeVerificationError::Cancelled)?;
    result
}

fn verify_module_inner(
    module: &BytecodeModule,
    cancel: &CancellationToken,
) -> Result<(), BytecodeVerificationError> {
    cancel
        .check()
        .map_err(|_| BytecodeVerificationError::Cancelled)?;
    if !module.dependencies.is_empty() {
        return Err(BytecodeVerificationError::InvalidProgramGraph);
    }
    verify_module_with_program(module, None, &mut FlowBudget::new(cancel))?;
    identity::validate_local(module, cancel)?;
    let mut resources = VerificationResources::new(vec![module], cancel)?;
    let scope = resources.scope(&[0], cancel)?;
    trait_bounds::verify_trait_bounds(0, None, &resources, &scope, cancel)?;
    Ok(())
}

pub(super) fn verify_module_with_program(
    module: &BytecodeModule,
    program: Option<&BytecodeProgram>,
    flow_budget: &mut FlowBudget,
) -> Result<Vec<Vec<AwaitLiveness>>, BytecodeVerificationError> {
    let cancel = flow_budget.cancel.clone();
    cancel
        .check()
        .map_err(|_| BytecodeVerificationError::Cancelled)?;
    statics::verify(module, program, &cancel)?;
    let mut constants = HashSet::with_capacity(module.constants.len());
    if !module
        .constants
        .iter()
        .all(|constant| constants.insert(constant))
    {
        return Err(BytecodeVerificationError::DuplicateConstant);
    }
    if module
        .paths
        .iter()
        .enumerate()
        .any(|(index, path)| path.id.index() != index || path.root_ty != ValueType::HostHandle)
    {
        return Err(BytecodeVerificationError::InvalidPathLayout);
    }
    let path_contracts = module
        .path_contracts()
        .map_err(|_| BytecodeVerificationError::InvalidPathLayout)?;
    for record in &module.paths {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        if !path_contracts.iter().any(|(_, contract)| {
            contract.fingerprint().ok() == Some(record.contract_fingerprint)
                && semantic_representation(&contract.result) == record.result_ty
                && (record.read_only || contract.access == PathAccess::ReadWrite)
        }) {
            return Err(BytecodeVerificationError::InvalidPathLayout);
        }
    }
    verify::validate(&module.public_items, &module.identity, &cancel)
        .map_err(|_| BytecodeVerificationError::InvalidPublicAbi)?;
    named_verify::validate(
        &module.named_declarations,
        &module.public_items,
        &module.identity,
        &cancel,
    )
    .map_err(|error| match error {
        LayoutValidationError::Cancelled => BytecodeVerificationError::Cancelled,
        _ => BytecodeVerificationError::InvalidPublicAbi,
    })?;
    private_types::validate(
        &module.private_types,
        &module.public_items,
        &module.identity,
        &module.structures,
        &module.enumerations,
        &cancel,
    )
    .map_err(|error| match error {
        LayoutValidationError::Cancelled => BytecodeVerificationError::Cancelled,
        _ => BytecodeVerificationError::InvalidPublicAbi,
    })?;
    validate_native_declarations(&module.native_declarations, &module.identity, &cancel)
        .map_err(|_| BytecodeVerificationError::InvalidPublicAbi)?;
    host::validate_path_operations(
        &module.native_declarations,
        &module.named_declarations,
        &module.external_types,
        &cancel,
    )
    .map_err(|error| match error {
        LayoutValidationError::Cancelled => BytecodeVerificationError::Cancelled,
        _ => BytecodeVerificationError::InvalidPathLayout,
    })?;
    if !native_signatures_match(&module.public_items, &module.native_declarations) {
        return Err(BytecodeVerificationError::InvalidPublicAbi);
    }
    verify::validate_trait_references(&module.trait_references, &module.identity, &cancel)
        .map_err(|_| BytecodeVerificationError::InvalidPublicAbi)?;
    verify::validate_trait_contracts(
        &module.trait_contracts,
        &module.public_items,
        &module.identity,
        &cancel,
    )
    .map_err(|_| BytecodeVerificationError::InvalidPublicAbi)?;
    layout::validate_layouts(&module.structures, &cancel)
        .map_err(|_| BytecodeVerificationError::InvalidStructLayout)?;
    if !layout::struct_abi_matches(
        &module.structures,
        &module.identity,
        &module.public_items,
        &cancel,
    )
    .map_err(|_| BytecodeVerificationError::Cancelled)?
    {
        return Err(BytecodeVerificationError::InvalidStructLayout);
    }
    if !layout::enum_abi_matches(
        &module.enumerations,
        &module.identity,
        &module.public_items,
        &cancel,
    )
    .map_err(|_| BytecodeVerificationError::Cancelled)?
    {
        return Err(BytecodeVerificationError::InvalidEnumLayout);
    }
    layout::validate_enum_layouts(&module.enumerations, &module.structures, &cancel)
        .map_err(|_| BytecodeVerificationError::InvalidEnumLayout)?;
    host::validate(
        &module.external_types,
        &module.public_items,
        &module.structures,
        &module.enumerations,
        &cancel,
    )
    .map_err(|error| BytecodeVerificationError::InvalidHostInterface(format!("{error:?}")))?;
    if !host::references_present(
        &module.external_types,
        module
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
            .chain(module.native_imports.iter().flat_map(|import| {
                import
                    .signature
                    .params
                    .iter()
                    .chain(iter::once(&import.signature.result))
            }))
            .chain(module.functions.iter().flat_map(|function| {
                let semantic = &function.metadata.semantic;
                semantic
                    .params
                    .values()
                    .chain(semantic.result.iter())
                    .chain(semantic.slots.values())
            })),
        &cancel,
    )
    .map_err(|_| BytecodeVerificationError::Cancelled)?
    {
        return Err(BytecodeVerificationError::InvalidHostInterface(
            "missing external type dependency".into(),
        ));
    }

    if module.function_table.len() != module.functions.len() {
        return Err(BytecodeVerificationError::FunctionTableLengthMismatch {
            functions: module.functions.len(),
            table: module.function_table.len(),
        });
    }
    let mut identities = HashSet::new();
    let mut suspensions = Vec::with_capacity(module.functions.len());
    for (index, function) in module.functions.iter().enumerate() {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        let expected_ref = FunctionRef::new(index);
        if function.id != expected_ref {
            return Err(BytecodeVerificationError::FunctionRecordMismatch {
                function: function.id,
            });
        }
        let Some(record) = module.function_table.get(index) else {
            unreachable!("function table length was already checked");
        };
        if record.id != function.id
            || record.name != function.name
            || record.params != function.metadata.params
            || record.return_type != function.metadata.return_type
            || record.effects != function.metadata.effects
        {
            return Err(BytecodeVerificationError::FunctionRecordMismatch {
                function: function.id,
            });
        }
        if record
            .identity
            .iter()
            .chain(&function.identity)
            .any(|identity| !identity.within_wire_limits())
        {
            return Err(BytecodeVerificationError::InvalidFunctionIdentity {
                function: function.id,
            });
        }
        if record.identity != function.identity {
            return Err(BytecodeVerificationError::FunctionRecordMismatch {
                function: function.id,
            });
        }
        if let Some(identity) = &function.identity
            && (!identity.valid_placement(&module.identity)
                || !identity.matches_suspension(function.metadata.effects.may_suspend)
                || identity
                    .arguments
                    .iter()
                    .any(|ty| !concrete_type_valid(ty, &cancel))
                || !identities.insert(identity))
        {
            return Err(BytecodeVerificationError::InvalidFunctionIdentity {
                function: function.id,
            });
        }
        suspensions.push(verify_function(module, function, program, flow_budget)?);
    }
    for function in &module.functions {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        if function
            .identity
            .as_ref()
            .and_then(|identity| identity.enclosing())
            .is_some_and(|parent| !identities.contains(parent))
        {
            return Err(BytecodeVerificationError::InvalidFunctionIdentity {
                function: function.id,
            });
        }
    }
    tail::verify(module, program, &cancel)?;
    verify_interface_tables(module, &cancel)?;
    Ok(suspensions)
}

fn verify_interface_tables(
    module: &BytecodeModule,
    cancel: &CancellationToken,
) -> Result<(), BytecodeVerificationError> {
    let declared = module
        .public_items
        .iter()
        .filter_map(|item| match item {
            PublicItem::InterfaceTable(table) => Some(table),
            _ => None,
        })
        .collect::<Vec<_>>();
    if declared.iter().any(|abi| {
        module
            .interface_tables
            .iter()
            .filter(|table| table.key == abi.key && table.arguments.is_empty())
            .count()
            != 1
    }) {
        return Err(BytecodeVerificationError::InvalidInterfaceTable);
    }
    let mut instances = HashSet::new();
    let mut wrappers = HashSet::new();
    for table in &module.interface_tables {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        if !instances.insert((&table.key, &table.arguments)) {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        }
        let Some(abi) = declared.iter().copied().find(|abi| abi.key == table.key) else {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        };
        if !table.arguments.is_empty()
            && abi
                .instantiate(&table.arguments, &abi.generic_params)
                .is_none()
        {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        }
        if table.arguments.iter().any(|ty| !ty.is_concrete())
            && table.arguments
                != abi
                    .generic_params
                    .iter()
                    .map(|p| p.as_type())
                    .collect::<Vec<_>>()
        {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        }
        let TyKind::Trait(trait_type) = abi.trait_type.kind() else {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        };
        let mut used = HashSet::new();
        for slot in &table.methods {
            cancel
                .check()
                .map_err(|_| BytecodeVerificationError::Cancelled)?;
            let Some(name) = slot.method.name() else {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            };
            if slot.method.kind() != Some(DefinitionKind::Method)
                || slot.method.occurrence() != Some(0)
                || slot.method.parent() != Some(&trait_type.declaration)
                || !used.insert(&slot.method)
            {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
            let Some(method) = abi
                .methods
                .iter()
                .find(|method| method.signature.name == name)
            else {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            };
            let identity = match slot.target {
                CallableTarget::Script(target) => {
                    let function = module
                        .functions
                        .get(target.index())
                        .ok_or(BytecodeVerificationError::InvalidInterfaceTable)?;
                    if matches!(method.implementation, CallableImplementation::Native(_)) {
                        return Err(BytecodeVerificationError::InvalidInterfaceTable);
                    }
                    if abi.key.is_bridge() {
                        if !bridge_method_matches(abi, slot, function, module) {
                            return Err(BytecodeVerificationError::InvalidInterfaceTable);
                        }
                        wrappers.insert(target);
                    }
                    function
                        .identity
                        .as_ref()
                        .ok_or(BytecodeVerificationError::InvalidInterfaceTable)?
                }
                CallableTarget::Native(target) => {
                    let import = module
                        .native_imports
                        .get(target.index())
                        .ok_or(BytecodeVerificationError::InvalidInterfaceTable)?;
                    if abi.key.is_bridge()
                        || match &method.implementation {
                            CallableImplementation::Native(binding) => binding != &import.binding,
                            _ => true,
                        }
                    {
                        return Err(BytecodeVerificationError::InvalidInterfaceTable);
                    }
                    &import.instance
                }
            };
            if !match abi.key.authored() {
                Some(owner) => {
                    identity.generated.is_none()
                        && identity.declaration.parent() == Some(owner)
                        && identity.declaration.kind() == Some(DefinitionKind::Method)
                        && identity.declaration.occurrence() == Some(0)
                        && identity.declaration.name() == Some(name)
                }
                None => abi.key.wrapper(&slot.method).as_ref() == Some(identity),
            } {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
            let body = match slot.target {
                CallableTarget::Script(target) => module.functions[target.index()]
                    .metadata
                    .semantic
                    .generic
                    .as_ref(),
                CallableTarget::Native(target) => {
                    module.native_imports[target.index()].generic.as_ref()
                }
            };
            if body.map_or(0, |body| body.parameters.len()) != slot.arguments.len()
                || identity.arguments.len()
                    + if matches!(slot.target, CallableTarget::Script(_)) {
                        slot.arguments.len()
                    } else {
                        0
                    }
                    != abi.generic_params.len() + method.signature.generic_params.len()
            {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
        }
        if (abi.generic_params.is_empty() || !table.arguments.is_empty())
            && abi
                .methods
                .iter()
                .filter(|method| {
                    method.signature.generic_params.is_empty()
                        || method
                            .signature
                            .params
                            .first()
                            .is_some_and(|parameter| parameter.name == "self")
                })
                .any(|method| {
                    table
                        .methods
                        .iter()
                        .filter(|slot| slot.method.name() == Some(method.signature.name.as_str()))
                        .count()
                        != 1
                })
        {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        }
    }
    // Only the verified adapter or interface route can declare a tuple body binder.
    for function in &module.functions {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        if matches!(
            function
                .identity
                .as_ref()
                .and_then(|id| id.generated.as_deref()),
            Some(GeneratedEntry::BridgeWrapper(_))
        ) && !wrappers.contains(&function.id)
        {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        }
        let semantic = &function.metadata.semantic;
        if let Some(BinderOwner::Tuple(tuple)) = semantic
            .generic
            .as_ref()
            .and_then(|body| body.parameters.first())
            .map(|parameter| &parameter.owner)
        {
            let admitted = match tuple.role {
                TupleBinderRole::Helper => semantic.protocol_adapter.is_some(),
                TupleBinderRole::Wrapper(_) => wrappers.contains(&function.id),
                TupleBinderRole::Table => false,
            };
            if !admitted {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
        }
    }
    Ok(())
}

fn bridge_method_matches(
    table: &InterfaceTable,
    slot: &InterfaceMethodSlot,
    function: &BytecodeFunction,
    module: &BytecodeModule,
) -> bool {
    let params = function.metadata.params.len();
    let [
        transport @ ..,
        BytecodeInstruction::Call {
            dst: Some(result),
            callee,
            args,
        },
        BytecodeInstruction::Return(Some(value)),
    ] = function.instructions.as_slice()
    else {
        return false;
    };
    if value != result
        || transport.len() > params
        || function.metadata.parameter_slots.len() != params
    {
        return false;
    }
    let target_matches = match (callee, &function.metadata.semantic.generic) {
        (CallTarget::Function(target), None) if table.generic_params.is_empty() => module
            .functions
            .get(target.index())
            .filter(|target| target.metadata.semantic.generic.is_none())
            .and_then(|target| target.metadata.semantic.protocol_adapter.as_ref())
            .is_some_and(|required| {
                required.receiver == table.for_type
                    && Ty::interface(required.interface.clone()) == table.trait_type
                    && required.member == slot.method
                    && required.arguments.is_empty()
            }),
        (
            CallTarget::Shared {
                target: CallableTarget::Script(target),
                contract,
                ..
            },
            Some(body),
        ) => {
            let Some(owner) = table.wrapper_binder(&slot.method) else {
                return false;
            };
            if body.parameters.len() != table.generic_params.len()
                || !body
                    .parameters
                    .iter()
                    .enumerate()
                    .all(|(position, param)| param.owner == owner && param.position == position)
            {
                return false;
            }
            let arguments: Vec<_> = body.parameters.iter().map(GenericParam::as_type).collect();
            let Some(applied) = table.instantiate(&arguments, &body.parameters) else {
                return false;
            };
            let TyKind::Trait(interface) = applied.trait_type.into_kind() else {
                return false;
            };
            let witness = SharedAdapterWitness {
                requirement: NativeCallableRequirement {
                    receiver: applied.for_type,
                    interface,
                    member: slot.method.clone(),
                    arguments: Vec::new(),
                },
                call: (**contract).clone(),
            };
            let Some((generic, required, _)) = witness.template() else {
                return false;
            };
            // Call verification also checks the shared call's module and indexed entry.
            module.functions.get(target.index()).is_some_and(|target| {
                target.identity.as_ref() == Some(&contract.instance)
                    && target.metadata.semantic.generic.as_ref() == Some(&generic)
                    && target.metadata.semantic.protocol_adapter.as_ref() == Some(&required)
            })
        }
        _ => false,
    };
    if args.len() != params || !target_matches {
        return false;
    }
    let homes = function
        .metadata
        .parameter_slots
        .iter()
        .collect::<HashSet<_>>();
    let mut destinations = HashSet::new();
    let mut transport = transport.iter();
    homes.len() == params
        && args
            .iter()
            .zip(&function.metadata.parameter_slots)
            .all(|(arg, home)| {
                if arg == home {
                    return true;
                }
                // A retained load may not clobber another parameter or an earlier argument.
                !homes.contains(arg)
                    && destinations.insert(arg)
                    && matches!(transport.next(), Some(BytecodeInstruction::Move { dst, src })
                if dst == arg && src == home)
            })
        && transport.next().is_none()
}

fn verify_function(
    module: &BytecodeModule,
    function: &BytecodeFunction,
    program: Option<&BytecodeProgram>,
    flow_budget: &mut FlowBudget,
) -> Result<Vec<AwaitLiveness>, BytecodeVerificationError> {
    if !matches!(
        function.instructions.last(),
        Some(
            BytecodeInstruction::Return(_)
                | BytecodeInstruction::Jump { .. }
                | BytecodeInstruction::Branch { .. }
                | BytecodeInstruction::PredicateBranch { .. }
                | BytecodeInstruction::Unreachable
        )
    ) {
        return Err(BytecodeVerificationError::InvalidOperation {
            function: function.id,
            reason: "function falls through without a terminator",
        });
    }
    verify_metadata_counts(function)?;
    verify_metadata_types(module, function)?;
    verify_root_layout(function)?;
    verify_debug_metadata(function)?;
    for target in &function.metadata.control_flow_targets {
        verify_jump(function, *target)?;
    }
    for instruction in &function.instructions {
        flow_budget
            .cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        verify_instruction(module, function, instruction, program)?;
    }
    let flow = flow::verify(function, flow_budget)?;
    access::verify(module, function, program, &flow, flow_budget)?;
    Ok(flow.awaits)
}

fn verify_root_layout(function: &BytecodeFunction) -> Result<(), BytecodeVerificationError> {
    if function.metadata.roots != RootSlotLayout::from_types(&function.metadata.slots) {
        return Err(BytecodeVerificationError::InvalidRootLayout {
            function: function.id,
        });
    }
    Ok(())
}

fn verify_metadata_types(
    module: &BytecodeModule,
    function: &BytecodeFunction,
) -> Result<(), BytecodeVerificationError> {
    for ty in iter::once(&function.metadata.return_type)
        .chain(&function.metadata.params)
        .chain(&function.metadata.slots)
    {
        if !module.types.contains(ty) {
            return Err(BytecodeVerificationError::MissingType {
                function: function.id,
                ty: *ty,
            });
        }
    }
    Ok(())
}

fn verify_metadata_counts(function: &BytecodeFunction) -> Result<(), BytecodeVerificationError> {
    let count = function.metadata.slots.len();
    let invalid = || BytecodeVerificationError::InvalidOperation {
        function: function.id,
        reason: "invalid slot or parameter layout",
    };
    if usize::try_from(function.slot_count).ok() != Some(count)
        || count > MAX_TABLE_RECORDS
        || function.metadata.params.len() != usize::from(function.parameter_count)
        || function.metadata.parameter_slots.len() != function.metadata.params.len()
    {
        return Err(invalid());
    }
    let mut entries = HashSet::new();
    for (index, (&slot, &ty)) in function
        .metadata
        .parameter_slots
        .iter()
        .zip(&function.metadata.params)
        .enumerate()
    {
        if !entries.insert(slot)
            || function.metadata.slots.get(slot.index()) != Some(&ty)
            || function
                .metadata
                .semantic
                .params
                .get(&index)
                .is_some_and(|expected| {
                    function
                        .metadata
                        .semantic
                        .slots
                        .get(&slot.index())
                        .is_some_and(|actual| actual != expected)
                })
        {
            return Err(invalid());
        }
    }
    if function
        .metadata
        .origins
        .first()
        .is_none_or(|origin| origin.instruction != 0)
        || function.metadata.origins.last().is_none_or(|origin| {
            origin.instruction.checked_add(1) != Some(function.instructions.len())
        })
        || function.metadata.origins.windows(2).any(|pair| {
            pair[1].instruction < pair[0].instruction
                || pair[1].instruction.saturating_sub(pair[0].instruction) > 1
        })
        || function.metadata.origins.is_empty()
        || function.metadata.origins.len() > MAX_INSTRUCTIONS
        || function
            .metadata
            .origins
            .iter()
            .any(|origin| origin.instruction >= function.instructions.len())
    {
        return Err(BytecodeVerificationError::InvalidOperation {
            function: function.id,
            reason: "invalid executable origin mapping",
        });
    }
    Ok(())
}

fn verify_debug_metadata(function: &BytecodeFunction) -> Result<(), BytecodeVerificationError> {
    for source_span in &function.metadata.debug.source_spans {
        verify_instruction_offset(function, source_span.instruction_offset)?;
    }
    for line in &function.metadata.debug.line_table {
        verify_instruction_offset(function, line.instruction_offset)?;
    }
    for point in &function.metadata.debug.safe_debug_points {
        verify_instruction_offset(function, point.instruction_offset)?;
    }
    for range in &function.metadata.debug.local_live_ranges {
        let _ = register_ty(function, range.slot)?;
        if range.start > range.end || range.end > function.instructions.len() {
            return Err(BytecodeVerificationError::InvalidJumpTarget {
                function: function.id,
                target: JumpTarget::new(range.end),
            });
        }
    }
    Ok(())
}

fn verify_instruction_offset(
    function: &BytecodeFunction,
    instruction_offset: usize,
) -> Result<(), BytecodeVerificationError> {
    if instruction_offset < function.instructions.len() {
        Ok(())
    } else {
        Err(BytecodeVerificationError::InvalidJumpTarget {
            function: function.id,
            target: JumpTarget::new(instruction_offset),
        })
    }
}

fn contract_error(function: &BytecodeFunction, error: ContractError) -> BytecodeVerificationError {
    match error {
        ContractError::TypeMismatch {
            context,
            expected,
            found,
        } => BytecodeVerificationError::TypeMismatch {
            function: function.id,
            context,
            expected,
            found,
        },
        ContractError::Intrinsic { intrinsic, reason } => {
            BytecodeVerificationError::RuntimePrimitiveSignatureMismatch {
                function: function.id,
                intrinsic,
                reason,
            }
        }
        ContractError::InvalidOperation { reason } => BytecodeVerificationError::InvalidOperation {
            function: function.id,
            reason,
        },
    }
}

fn verify_standard_intrinsic_call(
    function: &BytecodeFunction,
    dst: Option<Slot>,
    intrinsic: RuntimePrimitive,
    args: &[Slot],
) -> Result<(), BytecodeVerificationError> {
    let args = args
        .iter()
        .map(|arg| register_ty(function, *arg))
        .collect::<Result<Vec<_>, _>>()?;
    let dst = dst.map(|dst| register_ty(function, dst)).transpose()?;
    contracts::verify_intrinsic(dst, intrinsic, &args)
        .map_err(|error| contract_error(function, error))
}

fn verify_call_dst(
    function: &BytecodeFunction,
    dst: Option<Slot>,
    return_type: ValueType,
) -> Result<(), BytecodeVerificationError> {
    let dst = dst.map(|dst| register_ty(function, dst)).transpose()?;
    contracts::verify_call_dst(dst, return_type).map_err(|error| contract_error(function, error))
}

fn function_ref_exists(module: &BytecodeModule, target: FunctionRef) -> bool {
    target.index() < module.functions.len() && target.index() < module.function_table.len()
}

fn field_layout(
    module: &BytecodeModule,
    function: &BytecodeFunction,
    field: &FieldRef,
) -> Result<StructFieldLayout, BytecodeVerificationError> {
    module
        .structures
        .get(field.structure.index())
        .and_then(|layout| layout.apply(&field.arguments, &Default::default()))
        .and_then(|layout| layout.fields.get(field.slot as usize).cloned())
        .ok_or(BytecodeVerificationError::InvalidFieldReference {
            function: function.id,
            field: field.clone(),
        })
}

fn path_record<'a>(
    module: &'a BytecodeModule,
    function: &BytecodeFunction,
    path: PathId,
) -> Result<&'a PathRecord, BytecodeVerificationError> {
    let Some(record) = module.paths.get(path.index()) else {
        return Err(BytecodeVerificationError::InvalidPathId {
            function: function.id,
            path,
        });
    };
    if record.id == path {
        Ok(record)
    } else {
        Err(BytecodeVerificationError::InvalidPathId {
            function: function.id,
            path,
        })
    }
}

fn verify_dynamic_path_args(
    function: &BytecodeFunction,
    dynamic_args: &[Slot],
) -> Result<(), BytecodeVerificationError> {
    for arg in dynamic_args {
        let _ = register_ty(function, *arg)?;
    }
    Ok(())
}

fn verify_jump(
    function: &BytecodeFunction,
    target: JumpTarget,
) -> Result<(), BytecodeVerificationError> {
    if target.index() < function.instructions.len() {
        Ok(())
    } else {
        Err(BytecodeVerificationError::InvalidJumpTarget {
            function: function.id,
            target,
        })
    }
}

fn register_ty(
    function: &BytecodeFunction,
    register: Slot,
) -> Result<ValueType, BytecodeVerificationError> {
    function
        .metadata
        .slots
        .get(register.index())
        .copied()
        .ok_or(BytecodeVerificationError::InvalidRegister {
            function: function.id,
            register,
        })
}

fn expect_register_ty(
    function: &BytecodeFunction,
    register: Slot,
    expected: ValueType,
    context: &'static str,
) -> Result<(), BytecodeVerificationError> {
    let found = register_ty(function, register)?;
    if found == expected {
        Ok(())
    } else {
        Err(BytecodeVerificationError::TypeMismatch {
            function: function.id,
            context,
            expected,
            found,
        })
    }
}

fn module_slot_ty(
    module: &BytecodeModule,
    function: &BytecodeFunction,
    slot: ModuleSlot,
) -> Result<ValueType, BytecodeVerificationError> {
    module
        .module_slots
        .get(slot.index())
        .map(|slot| semantic_representation(&slot.contract.ty))
        .ok_or(BytecodeVerificationError::InvalidModuleSlot {
            function: function.id,
            slot,
        })
}

fn constant_type(constant: &ConstantOperand) -> ValueType {
    match constant {
        ConstantOperand::Unit => ValueType::Unit,
        ConstantOperand::Bool(_) => ValueType::Bool,
        ConstantOperand::I32(_) => ValueType::I32,
        ConstantOperand::I64(_) => ValueType::I64,
        ConstantOperand::F32(_) => ValueType::F32,
        ConstantOperand::F64(_) => ValueType::F64,
        ConstantOperand::U64(_) => ValueType::U64,
        ConstantOperand::Str(_) => ValueType::Str,
        ConstantOperand::Char(_) => ValueType::Char,
    }
}

fn ir_binary_op(op: BinaryOp) -> MirBinaryOp {
    match op {
        BinaryOp::Numeric(op) => MirBinaryOp::Numeric(op),
        BinaryOp::Add => MirBinaryOp::Add,
        BinaryOp::Sub => MirBinaryOp::Sub,
        BinaryOp::Mul => MirBinaryOp::Mul,
        BinaryOp::Div => MirBinaryOp::Div,
        BinaryOp::Rem => MirBinaryOp::Rem,
        BinaryOp::Eq => MirBinaryOp::Eq,
        BinaryOp::NotEq => MirBinaryOp::NotEq,
        BinaryOp::IdentityEq => MirBinaryOp::IdentityEq,
        BinaryOp::IdentityNotEq => MirBinaryOp::IdentityNotEq,
        BinaryOp::Lt => MirBinaryOp::Lt,
        BinaryOp::Gt => MirBinaryOp::Gt,
        BinaryOp::Le => MirBinaryOp::Le,
        BinaryOp::Ge => MirBinaryOp::Ge,
    }
}
