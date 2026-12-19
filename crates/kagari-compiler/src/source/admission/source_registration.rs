//! Match executable provider evidence to authored, checked declarations.

use super::AdmissionError;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::HostFieldRef,
        native::{NativeStorageLayout, snapshot_getter},
        reference::ReferenceAccess,
        verify::{DeclarationValidationError, type_definition_valid, validate_native_declarations},
    },
    native_import::foundation::FoundationNative,
};
use kagari_hir::{
    collections::HashMap,
    hir::item::{Item, adt::NativeTypeDeclaration, function::FunctionImplementation},
};
use kagari_sema::{
    CheckedAnalysis,
    aggregates::{CatalogView, NativeTypeSignature},
    compile_input::native::AuthoredNative,
    resolver::resolved::ResolvedName,
    typeck::{GenericBounds, native_contracts::NativeProofError},
};
use kagari_types::{
    language::{binding::future_declaration, constructors::NativeTypeConstructor},
    ty::{GenericBound, NominalTy, Ty, substitution::TypeTransformError},
    visibility::Visibility,
};

#[derive(Default)]
pub(super) struct ProviderEvidence {
    pub(super) host_schemas: Vec<TypeDeclaration>,
    pub(super) host_fields: Vec<HostFieldRef>,
    pub(super) natives: HashMap<DefinitionId, NativeDeclaration>,
    pub(super) getters: HashMap<DefinitionId, DefinitionId>,
}

impl ProviderEvidence {
    pub(super) fn admit(
        module: &CheckedAnalysis,
        provider: Option<&ExecutableModule>,
        contains: &impl Fn(&DefinitionId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        let catalog = module
            .aggregates
            .scope(cancel)
            .map_err(|_| AdmissionError::Cancelled)?;
        let Some(provider) = provider else {
            match_schemas(module, &catalog, Vec::new(), cancel)?;
            let natives = match_callables(module, Vec::new(), cancel)?;
            match_storage(module, &catalog, Vec::new(), &natives, cancel)?;
            return Ok(Self {
                natives,
                ..Self::default()
            });
        };
        let mut records = project_records(module, provider, contains, cancel)?;
        records.host_schemas = match_schemas(module, &catalog, records.host_schemas, cancel)?;
        records
            .validate_host_fields(cancel)
            .map_err(|error| match error {
                DefinitionReferenceError::InvalidContract => AdmissionError::InvalidModule(
                    "invalid executable Host schema or field registration",
                ),
                error => AdmissionError::invalid_evidence(error),
            })?;
        let natives = match_callables(module, records.native_declarations, cancel)?;
        let getters = match_storage(module, &catalog, records.native_storage, &natives, cancel)?;
        Ok(Self {
            host_schemas: records.host_schemas,
            host_fields: records.host_fields,
            natives,
            getters,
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
        .saturating_add(records.host_fields.len())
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
    cancel.check().map_err(|_| AdmissionError::Cancelled)?;
    Ok(records.clone())
}

fn match_callables(
    module: &CheckedAnalysis,
    mut callables: Vec<NativeDeclaration>,
    cancel: &CancellationToken,
) -> Result<HashMap<DefinitionId, NativeDeclaration>, AdmissionError> {
    // Match written projections before admitting only their checked, closed results.
    let mut sources = Vec::with_capacity(callables.len());
    for native in &mut callables {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let id = &native.declaration;
        if FoundationNative::for_id(id).is_some() {
            return Err(AdmissionError::InvalidModule(
                "reserved Native binding cannot take provider evidence",
            ));
        }
        let authored = module.authored_native(id, cancel)?;
        if native.function.implementation != CallableImplementation::Native(id.clone())
            || native.function.signature != authored.declared_signature(cancel)?.signature
        {
            return Err(AdmissionError::InvalidModule(
                "Native declaration and provider signature disagree",
            ));
        }
        native.function.signature = authored.normalized_signature(cancel)?.signature;
        sources.push(authored);
    }
    validate_native_declarations(&callables, module.lowered.source.module_identity(), cancel)
        .map_err(|error| {
            if cancel.check().is_err() || error == DeclarationValidationError::Cancelled {
                AdmissionError::Cancelled
            } else {
                AdmissionError::InvalidModule("invalid executable Native declaration")
            }
        })?;
    let mut result = HashMap::default();
    for (native, authored) in callables.into_iter().zip(sources) {
        validate_callable_proofs(&authored, &native, cancel)?;
        result.insert(native.declaration.clone(), native);
    }
    check_native_coverage(module, &mut result, cancel)?;
    Ok(result)
}

fn match_storage(
    module: &CheckedAnalysis,
    catalog: &CatalogView<'_>,
    storage: Vec<TypeDeclaration>,
    natives: &HashMap<DefinitionId, NativeDeclaration>,
    cancel: &CancellationToken,
) -> Result<HashMap<DefinitionId, DefinitionId>, AdmissionError> {
    let future = future_declaration();
    let mut by_id = HashMap::default();
    let mut getters = HashMap::default();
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
    for declaration in &module.lowered.module.headers.native_types {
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
            if !declaration.fields.is_empty() {
                return Err(AdmissionError::InvalidModule(
                    "reserved Native type cannot declare fields",
                ));
            }
            continue;
        }
        let ty = by_id
            .remove(id)
            .ok_or_else(|| AdmissionError::MissingNativeStorage(id.clone()))?;
        let checked = validate_storage(module, catalog, declaration, id, &ty, cancel)?;
        if !checked.fields.is_empty() {
            bind_snapshot_fields(catalog, checked, natives, &mut getters, cancel)?;
        }
    }
    if !by_id.is_empty() {
        return Err(AdmissionError::InvalidModule(
            "provider storage has no checked Native storage declaration",
        ));
    }
    Ok(getters)
}

fn validate_storage<'a>(
    module: &CheckedAnalysis,
    catalog: &CatalogView<'a>,
    declaration: &NativeTypeDeclaration,
    id: &DefinitionId,
    ty: &TypeDef,
    cancel: &CancellationToken,
) -> Result<&'a NativeTypeSignature, AdmissionError> {
    let source = &module.lowered.source;
    let checked = catalog
        .native_type(id)
        .filter(|signature| !signature.is_host)
        .ok_or(AdmissionError::InvalidModule(
            "missing checked Native storage signature",
        ))?;
    let location = module
        .lowered
        .module
        .item_site(Item::NativeType(declaration.id))
        .name
        .and_then(|span| source.span(span));
    if location.is_none() || checked.declaration.source_location() != location {
        return Err(AdmissionError::InvalidModule(
            "Native storage declaration has no matching source origin",
        ));
    }
    let layout = NativeStorageLayout::from_definition(id);
    if ty.kind != TypeDefKind::NativeStorage(layout)
        || !ty.fields.is_empty()
        || checked.fields.len() != declaration.fields.len()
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
        || ty.bounds != storage_bounds(catalog, &checked.bounds, cancel)?
    {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        return Err(AdmissionError::InvalidModule(
            "Native storage declaration and provider contract disagree",
        ));
    }
    Ok(checked)
}

/// A source field has no slot in opaque storage. Its inherent getter needs
/// executable evidence and the same public access for cross-module calls.
fn bind_snapshot_fields(
    catalog: &CatalogView<'_>,
    owner: &NativeTypeSignature,
    natives: &HashMap<DefinitionId, NativeDeclaration>,
    getters: &mut HashMap<DefinitionId, DefinitionId>,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let invalid = AdmissionError::InvalidModule("invalid Native snapshot field adapter");
    if NativeStorageLayout::from_definition(&owner.id) != NativeStorageLayout::Opaque
        || !owner.generic_params.is_empty()
        || !owner.bounds.is_empty()
    {
        return Err(invalid);
    }
    let receiver = Ty::native_object(NominalTy {
        declaration: owner.id.clone(),
        arguments: Vec::new(),
        associated_types: Default::default(),
    });
    let mut required = HashMap::default();
    for field in &owner.fields {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if field.owner != owner.id
            || field.visibility != Visibility::Public
            || field.writeability.is_var()
            || !field.ty.is_concrete()
            || required
                .insert(snapshot_getter(&field.name), field)
                .is_some()
        {
            return Err(invalid);
        }
    }
    let before = getters.len();
    for method in catalog.inherent_methods_for(&receiver, cancel) {
        let method = method.map_err(|_| AdmissionError::Cancelled)?;
        if method.owner != receiver || method.declaration.module() != owner.id.module() {
            continue;
        }
        let Some(field) = method
            .declaration
            .name()
            .and_then(|name| required.get(name))
        else {
            continue;
        };
        let Some(native) = natives.get(&method.declaration) else {
            return Err(invalid);
        };
        let function = &native.function;
        let signature = &function.signature;
        if method.visibility != Visibility::Public
            || function.method_policy.receiver_access != Some(ReferenceAccess::Shared)
            || function.host_policy.is_some()
            || !signature.generic_params.is_empty()
            || !signature.bounds.is_empty()
            || !matches!(signature.params.as_slice(), [param]
                if param.name == "self" && !param.mutable && param.ty == receiver)
            || signature.return_type
                != catalog.canonical_value_type(&catalog.normalize_type(&field.ty))
            || native.concrete_result.is_some()
            || !native.callable_requirements.is_empty()
            || getters
                .insert(field.id.clone(), method.declaration.clone())
                .is_some()
        {
            return Err(invalid);
        }
    }
    if getters.len() - before != required.len() {
        return Err(invalid);
    }
    Ok(())
}

fn storage_bounds(
    catalog: &CatalogView<'_>,
    bounds: &GenericBounds,
    cancel: &CancellationToken,
) -> Result<Vec<GenericBound>, AdmissionError> {
    let bounds = bounds
        .iter()
        .filter(|(_, constraints)| !constraints.is_empty())
        .map(|(ty, constraints)| GenericBound {
            ty: catalog.canonical_value_type(ty),
            constraints: constraints
                .iter()
                .map(|ty| catalog.canonical_interface_application(ty))
                .collect(),
        });
    GenericBound::normalize(bounds, cancel).map_err(|error| match error {
        TypeTransformError::Cancelled => AdmissionError::Cancelled,
        _ => AdmissionError::InvalidModule("invalid checked Native storage bounds"),
    })
}

fn match_schemas(
    module: &CheckedAnalysis,
    catalog: &CatalogView<'_>,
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
    for declaration in &module.lowered.module.headers.native_types {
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
        let checked = catalog
            .native_type(id)
            .filter(|signature| signature.is_host)
            .ok_or(AdmissionError::InvalidModule(
                "missing checked Host signature",
            ))?;
        let location = module
            .lowered
            .module
            .item_site(Item::NativeType(declaration.id))
            .name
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
            || !ty.generic_params.is_empty()
            || !ty.bounds.is_empty()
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
                            != catalog.canonical_value_type(&catalog.normalize_type(&checked.ty))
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

fn check_native_coverage(
    module: &CheckedAnalysis,
    natives: &mut HashMap<DefinitionId, NativeDeclaration>,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    for function in &module.lowered.module.headers.functions {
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
            let declaration = validate_foundation_native(module, id, reserved, cancel)?;
            natives.insert(id.clone(), declaration);
        } else if !natives.contains_key(id) {
            return Err(AdmissionError::MissingNativeEvidence(id.clone()));
        }
    }
    Ok(())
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
                &Ty::interface(required.interface.clone()),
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
) -> Result<NativeDeclaration, AdmissionError> {
    // A reserved name alone grants nothing. Compare the actual checked source
    // signature with the independent runtime contract, even for packaged source.
    let authored = module.authored_native(id, cancel)?;
    let signature = authored.normalized_signature(cancel)?.signature;
    let declaration = NativeDeclaration {
        declaration: id.clone(),
        function: FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Native(authored.declaration().clone()),
            signature,
        },
        concrete_result: None,
        callable_requirements: Vec::new(),
    };
    if authored.header().visibility != Visibility::Private
        || !reserved.declaration_matches(&declaration)
    {
        return Err(AdmissionError::InvalidModule(
            "reserved Native declaration and runtime ABI disagree",
        ));
    }
    Ok(declaration)
}
