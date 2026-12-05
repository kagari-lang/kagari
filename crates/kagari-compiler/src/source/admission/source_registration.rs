//! Match executable provider evidence to authored, checked declarations.

use super::AdmissionError;

use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_contract::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        native::NativeStorageLayout,
        path::{HostPathDeclaration, HostPathSegmentDeclaration},
        verify::{DeclarationValidationError, type_definition_valid, validate_native_declarations},
    },
    native_import::foundation::FoundationNative,
};
use kagari_hir::{
    CheckedAnalysis,
    collections::{HashMap, HashSet},
    compile_input::native::AuthoredNative,
    hir::item::{adt::NativeTypeDeclaration, function::FunctionImplementation},
    resolver::resolved::ResolvedName,
    typeck::{GenericBounds, native_contracts::NativeProofError},
    types::semantic::{lower_nominal_type, lower_type},
};
use kagari_types::{
    callable::CallableKind,
    language::{
        binding::future_declaration,
        constructors::{NativeTypeConstructor, language_type},
    },
    ty::{GenericBound, Ty, substitution::TypeTransformError},
    visibility::Visibility,
};

use std::slice;

#[derive(Default)]
pub(super) struct ProviderEvidence {
    pub(super) host_schemas: Vec<TypeDeclaration>,
    pub(super) host_paths: Vec<HostPathDeclaration>,
    pub(super) natives: HashMap<DefinitionId, NativeDeclaration>,
}

impl ProviderEvidence {
    pub(super) fn admit(
        module: &CheckedAnalysis,
        provider: Option<&ExecutableModule>,
        contains: &impl Fn(&DefinitionId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        let Some(provider) = provider else {
            match_schemas(module, Vec::new(), cancel)?;
            match_callables(module, Vec::new(), cancel)?;
            match_storage(module, Vec::new(), cancel)?;
            return Ok(Self::default());
        };
        let records = project_records(module, provider, contains, cancel)?;
        let host_schemas = match_schemas(module, records.host_schemas, cancel)?;
        match_paths(
            &host_schemas,
            &records.host_paths,
            &records.native_declarations,
            cancel,
        )?;
        let natives = match_callables(module, records.native_declarations, cancel)?;
        match_storage(module, records.native_storage, cancel)?;
        Ok(Self {
            host_schemas,
            host_paths: records.host_paths,
            natives,
        })
    }
}

fn project_records(
    module: &CheckedAnalysis,
    records: &ExecutableModule,
    contains: &impl Fn(&DefinitionId) -> bool,
    cancel: &CancellationToken,
) -> Result<ExecutableModule, AdmissionError> {
    if &records.identity != module.lowered.source.module_identity() {
        return Err(AdmissionError::InvalidModule(
            "provider module identity mismatch",
        ));
    }
    if records
        .host_schemas
        .len()
        .saturating_add(records.host_paths.len())
        .saturating_add(records.native_declarations.len())
        .saturating_add(records.native_storage.len())
        > 4096
    {
        return Err(AdmissionError::InvalidModule(
            "too many executable provider records",
        ));
    }
    records
        .visit_definition_ids(
            &mut |id| {
                if contains(id) {
                    Ok(())
                } else {
                    Err(DefinitionReferenceError::InvalidContract)
                }
            },
            cancel,
        )
        .map_err(AdmissionError::invalid_evidence)?;
    validate_native_records(module, &records.native_declarations, cancel)?;
    cancel.check().map_err(|_| AdmissionError::Cancelled)?;
    Ok(records.clone())
}

fn validate_native_records(
    module: &CheckedAnalysis,
    records: &[NativeDeclaration],
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    validate_native_declarations(records, module.lowered.source.module_identity(), cancel).map_err(
        |error| {
            if cancel.check().is_err() || error == DeclarationValidationError::Cancelled {
                AdmissionError::Cancelled
            } else {
                AdmissionError::InvalidModule("invalid executable Native declaration")
            }
        },
    )
}

fn match_storage(
    module: &CheckedAnalysis,
    storage: Vec<TypeDeclaration>,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let future = future_declaration();
    let mut by_id = HashMap::default();
    for record in storage {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if by_id
            .insert(record.declaration, record.definition)
            .is_some()
        {
            return Err(AdmissionError::InvalidModule(
                "duplicate provider Native storage record",
            ));
        }
    }
    for declaration in &module.lowered.module.native_types {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if declaration.is_host {
            continue;
        }
        let id = module
            .declarations
            .definition(ResolvedName::NativeType(declaration.id))
            .ok_or(AdmissionError::InvalidModule(
                "missing Native type identity",
            ))?;
        if &future == id || NativeTypeConstructor::from_definition(id).is_some() {
            continue;
        }
        let ty = by_id
            .remove(id)
            .ok_or_else(|| AdmissionError::MissingNativeStorage(id.clone()))?;
        validate_storage(module, declaration, id, &ty, cancel)?;
    }
    if !by_id.is_empty() {
        return Err(AdmissionError::InvalidModule(
            "provider storage has no checked Native storage declaration",
        ));
    }
    Ok(())
}

fn validate_storage(
    module: &CheckedAnalysis,
    declaration: &NativeTypeDeclaration,
    id: &DefinitionId,
    ty: &TypeDef,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let source = &module.lowered.source;
    let checked = module
        .aggregates
        .native_type(id)
        .filter(|signature| !signature.is_host)
        .ok_or(AdmissionError::InvalidModule(
            "missing checked Native storage signature",
        ))?;
    let location = declaration
        .origin
        .source_span()
        .and(declaration.name_span)
        .and_then(|span| source.span(span));
    if location.is_none() || checked.declaration.source_location() != location {
        return Err(AdmissionError::InvalidModule(
            "Native storage declaration has no matching source origin",
        ));
    }
    let layout = if language_type(id, "kagari-core", "task", "Task") {
        NativeStorageLayout::Task
    } else if language_type(id, "kagari-core", "task", "TaskScope") {
        NativeStorageLayout::TaskScope
    } else {
        NativeStorageLayout::Opaque
    };
    if ty.kind != TypeDefKind::NativeStorage(layout)
        || !ty.fields.is_empty()
        || !checked.fields.is_empty()
        || !declaration.trait_bounds.is_empty()
        || ty.generic_params.len() != checked.generic_params.len()
        || ty
            .generic_params
            .iter()
            .zip(&checked.generic_params)
            .any(|(expected, actual)| {
                expected.owner != actual.owner || expected.position != actual.position
            })
        || !type_definition_valid(ty, id, cancel)
        || ty.bounds != storage_bounds(module, &checked.bounds, cancel)?
    {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        return Err(AdmissionError::InvalidModule(
            "Native storage declaration and provider contract disagree",
        ));
    }
    Ok(())
}

fn storage_bounds(
    module: &CheckedAnalysis,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> Result<Vec<GenericBound>, AdmissionError> {
    let catalog = &module.aggregates;
    let bounds = bounds
        .iter()
        .filter(|(_, constraints)| !constraints.is_empty())
        .map(|(ty, constraints)| GenericBound {
            ty: lower_type(&catalog.canonical_value_type(ty)),
            constraints: constraints
                .iter()
                .map(|ty| lower_nominal_type(&catalog.canonical_interface_application(ty)))
                .collect(),
        });
    GenericBound::normalize(bounds, cancel).map_err(|error| match error {
        TypeTransformError::Cancelled => AdmissionError::Cancelled,
        _ => AdmissionError::InvalidModule("invalid checked Native storage bounds"),
    })
}

fn match_schemas(
    module: &CheckedAnalysis,
    schemas: Vec<TypeDeclaration>,
    cancel: &CancellationToken,
) -> Result<Vec<TypeDeclaration>, AdmissionError> {
    let source = &module.lowered.source;
    let mut by_id = HashMap::default();
    for schema in schemas {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if by_id.insert(schema.declaration.clone(), schema).is_some() {
            return Err(AdmissionError::InvalidModule(
                "duplicate provider Host schema",
            ));
        }
    }
    let mut result = Vec::new();
    for declaration in &module.lowered.module.native_types {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if !declaration.is_host {
            continue;
        }
        let id = module
            .declarations
            .definition(ResolvedName::NativeType(declaration.id))
            .ok_or(AdmissionError::InvalidModule("missing Host type identity"))?;
        let schema = by_id
            .remove(id)
            .ok_or_else(|| AdmissionError::MissingHostSchema(id.clone()))?;
        let checked = module
            .aggregates
            .native_type(id)
            .filter(|signature| signature.is_host)
            .ok_or(AdmissionError::InvalidModule(
                "missing checked Host signature",
            ))?;
        let location = declaration
            .origin
            .source_span()
            .and(declaration.name_span)
            .and_then(|span| source.span(span));
        if location.is_none() || checked.declaration.source_location() != location {
            return Err(AdmissionError::InvalidModule(
                "Host declaration has no matching source origin",
            ));
        }
        let ty = &schema.definition;
        if !matches!(ty.kind, TypeDefKind::Host(_))
            || !checked.generic_params.is_empty()
            || !checked.bounds.is_empty()
            || !ty.bounds.is_empty()
            || !type_definition_valid(ty, id, cancel)
            || ty.fields.len() != checked.fields.len()
            || ty
                .fields
                .iter()
                .zip(&checked.fields)
                .any(|(field, checked)| {
                    field.name != checked.name
                        || field.visibility != checked.visibility
                        || field.mutable != checked.writeability.is_var()
                        || checked.ty.is_unresolved()
                        || field.ty
                            != lower_type(&module.aggregates.canonical_value_type(
                                &module.aggregates.normalize_type(&checked.ty),
                            ))
                })
        {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            return Err(AdmissionError::InvalidModule(
                "Host declaration and provider schema disagree",
            ));
        }
        result.push(schema);
    }
    if !by_id.is_empty() {
        return Err(AdmissionError::InvalidModule(
            "provider schema has no checked Host declaration",
        ));
    }
    Ok(result)
}

fn match_paths(
    schemas: &[TypeDeclaration],
    paths: &[HostPathDeclaration],
    callables: &[NativeDeclaration],
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let mut exact = HashSet::default();
    let mut field_paths = HashSet::default();
    let roots = schemas
        .iter()
        .map(|schema| schema.declaration.clone())
        .collect::<HashSet<_>>();
    for path in paths {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if !roots.contains(&path.root) {
            return Err(AdmissionError::InvalidModule(
                "provider path root has no owned Host schema",
            ));
        }
        if !exact.insert(path)
            || path
                .segments
                .iter()
                .all(|segment| matches!(segment, HostPathSegmentDeclaration::Field(_)))
                && !field_paths.insert((path.root.clone(), &path.segments))
        {
            return Err(AdmissionError::InvalidModule(
                "duplicate or ambiguous provider Host path",
            ));
        }
    }
    for native in callables {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if native
            .path_operation
            .as_ref()
            .is_some_and(|operation| !exact.contains(&operation.path))
        {
            return Err(AdmissionError::InvalidModule(
                "Native path operation has no registered provider path",
            ));
        }
    }
    Ok(())
}

fn match_callables(
    module: &CheckedAnalysis,
    callables: Vec<NativeDeclaration>,
    cancel: &CancellationToken,
) -> Result<HashMap<DefinitionId, NativeDeclaration>, AdmissionError> {
    let mut result = HashMap::default();
    for mut native in callables {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let id = &native.declaration;
        if FoundationNative::for_id(id).is_some() {
            return Err(AdmissionError::InvalidModule(
                "reserved Native binding cannot take provider evidence",
            ));
        }
        let authored = module.authored_native(id, cancel)?;
        let expected = authored.declared_signature(cancel)?;
        if native.function.implementation != CallableImplementation::Native(id.clone())
            || native.function.signature != expected.signature
            || native.function.kind() != expected.kind
        {
            return Err(AdmissionError::InvalidModule(
                "Native declaration and provider signature disagree",
            ));
        }
        validate_callable_proofs(&authored, &native, cancel)?;
        let abi = authored.normalized_signature(cancel)?;
        if abi.kind != expected.kind {
            return Err(AdmissionError::InvalidModule(
                "normalized Native declaration changed callable kind",
            ));
        }
        if abi.signature != native.function.signature {
            native.function.signature = abi.signature;
            validate_native_records(module, slice::from_ref(&native), cancel)?;
        }
        result.insert(id.clone(), native);
    }
    for function in &module.lowered.module.functions {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if !matches!(function.implementation, FunctionImplementation::Native) {
            continue;
        }
        let id = module
            .declarations
            .definition(ResolvedName::Function(function.id))
            .ok_or(AdmissionError::InvalidModule(
                "missing authored Native identity",
            ))?;
        if let Some(reserved) = FoundationNative::for_id(id) {
            validate_foundation_native(module, id, reserved, cancel)?;
        } else if !result.contains_key(id) {
            return Err(AdmissionError::MissingNativeEvidence(id.clone()));
        }
    }
    Ok(result)
}

fn validate_callable_proofs(
    authored: &AuthoredNative<'_>,
    native: &NativeDeclaration,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    cancel.check().map_err(|_| AdmissionError::Cancelled)?;
    if native.callable_requirements.is_empty() && native.concrete_result.is_none() {
        return Ok(());
    }
    let proofs = authored.proofs(cancel).map_err(invalid_proof)?;
    for required in &native.callable_requirements {
        proofs
            .prove_operation(
                &required.receiver,
                &Ty::Trait(required.interface.clone()),
                &required.member,
                &required.arguments,
            )
            .map_err(invalid_proof)?;
    }
    if let Some(result) = &native.concrete_result {
        proofs
            .prove_concrete_result(result)
            .map_err(invalid_proof)?;
    }
    cancel.check().map_err(|_| AdmissionError::Cancelled)
}

fn invalid_proof(error: NativeProofError) -> AdmissionError {
    match error {
        NativeProofError::Cancelled => AdmissionError::Cancelled,
        NativeProofError::LimitExceeded
        | NativeProofError::InvalidApplication(_)
        | NativeProofError::Unsatisfied(_) => AdmissionError::InvalidModule(
            "Native callable requirements or concrete result are not proven",
        ),
    }
}

fn validate_foundation_native(
    module: &CheckedAnalysis,
    id: &DefinitionId,
    reserved: FoundationNative,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    // A reserved name alone grants nothing. Compare the actual checked source
    // signature with the independent runtime contract, even for packaged source.
    let authored = module.authored_native(id, cancel)?;
    let abi = authored.normalized_signature(cancel)?;
    let declaration = NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Native(authored.declaration().clone()),
            signature: abi.signature,
        },
        path_operation: None,
        concrete_result: None,
        callable_requirements: Vec::new(),
    };
    if abi.kind != CallableKind::Native
        || authored.header().visibility != Visibility::Private
        || !reserved.declaration_matches(&declaration)
    {
        return Err(AdmissionError::InvalidModule(
            "reserved Native declaration and runtime ABI disagree",
        ));
    }
    Ok(())
}
