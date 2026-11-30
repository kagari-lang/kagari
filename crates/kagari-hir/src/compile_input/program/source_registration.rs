//! Match executable provider evidence to authored, checked declarations.

use super::AdmissionError;
use crate::{
    CheckedAnalysis, DiagnosticBuffer,
    collections::{HashMap, HashSet},
    compile_input::native::{authored_native, project_declared_signature, project_signature},
    hir::item::{adt::NativeTypeDeclaration, function::FunctionImplementation},
    resolver::resolved::ResolvedName,
    typeck::{
        GenericBounds,
        native_contracts::{NativeContractCheck, trait_self_owner},
    },
    types::semantic::{lower_nominal_type, lower_type},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        mapping::{DefinitionMapper, DefinitionMappingError},
        metadata::DefinitionMetadata,
        scoped::RemapDefinitions,
        table::{DefinitionId, DefinitionTable},
    },
};
use kagari_contract::native_import::foundation::FoundationNative;
use kagari_types::{
    declaration::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        native::{NativeStorageLayout, NativeTypeConstructor, language_type},
        path::{HostPathDeclaration, HostPathSegmentDeclaration},
        verify::{DeclarationValidationError, type_definition_valid, validate_native_declarations},
    },
    language::binding::future_declaration,
    ty::{GenericBound, substitution::TypeTransformError},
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
        provider: Option<&DefinitionMetadata<ExecutableModule>>,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        let Some(provider) = provider else {
            match_schemas(module, Vec::new(), cancel)?;
            match_callables(module, Vec::new(), cancel)?;
            match_storage(module, Vec::new(), cancel)?;
            return Ok(Self::default());
        };
        let records = project_records(module, provider, cancel)?;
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
    provider: &DefinitionMetadata<ExecutableModule>,
    cancel: &CancellationToken,
) -> Result<ExecutableModule, AdmissionError> {
    let records = provider.records();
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
    let target = module.definitions();
    let mut resolve = |id: &DefinitionId| {
        target
            .lookup(&provider.definitions().resolve(*id)?.to_path())
            .ok_or(DefinitionMappingError::InvalidContract)
    };
    let projected = records
        .remap_definitions(&mut DefinitionMapper::new(&mut resolve, target, cancel))
        .map_err(AdmissionError::evidence_mapping)?;
    validate_native_records(module, &projected.native_declarations, target, cancel)?;
    Ok(projected)
}

fn validate_native_records(
    module: &CheckedAnalysis,
    records: &[NativeDeclaration],
    table: &DefinitionTable,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    validate_native_declarations(
        records,
        module.lowered.source.module_identity(),
        table,
        cancel,
    )
    .map_err(|error| {
        if cancel.check().is_err() || error == DeclarationValidationError::Cancelled {
            AdmissionError::Cancelled
        } else {
            AdmissionError::InvalidModule("invalid executable Native declaration")
        }
    })
}

fn match_storage(
    module: &CheckedAnalysis,
    storage: Vec<TypeDeclaration>,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let definitions = module.definitions();
    let future = definitions.lookup(&future_declaration());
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
        let id = *module
            .declarations
            .definition(ResolvedName::NativeType(declaration.id))
            .ok_or(AdmissionError::InvalidModule(
                "missing Native type identity",
            ))?;
        if future == Some(id) || NativeTypeConstructor::from_definition(id, definitions).is_some() {
            continue;
        }
        let identity = definitions
            .resolve(id)
            .map_err(|_| AdmissionError::InvalidModule("invalid Native type identity"))?;
        let ty = by_id
            .remove(&id)
            .ok_or_else(|| AdmissionError::MissingNativeStorage(identity.to_path()))?;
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
    id: DefinitionId,
    ty: &TypeDef,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let definitions = module.definitions();
    let source = &module.lowered.source;
    let checked = module
        .aggregates
        .native_type(&id)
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
    let layout = if language_type(id, definitions, "kagari-core", "task", "Task") {
        NativeStorageLayout::Task
    } else if language_type(id, definitions, "kagari-core", "task", "TaskScope") {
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
        || !type_definition_valid(ty, id, cancel, definitions)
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
    let definitions = module.definitions();
    let bounds = bounds
        .iter()
        .filter(|(_, constraints)| !constraints.is_empty())
        .map(|(ty, constraints)| GenericBound {
            ty: lower_type(&catalog.canonical_value_type(definitions, ty)),
            constraints: constraints
                .iter()
                .map(|ty| {
                    lower_nominal_type(&catalog.canonical_interface_application(definitions, ty))
                })
                .collect(),
        });
    GenericBound::normalize(bounds, definitions, cancel).map_err(|error| match error {
        TypeTransformError::Cancelled => AdmissionError::Cancelled,
        _ => AdmissionError::InvalidModule("invalid checked Native storage bounds"),
    })
}

fn match_schemas(
    module: &CheckedAnalysis,
    schemas: Vec<TypeDeclaration>,
    cancel: &CancellationToken,
) -> Result<Vec<TypeDeclaration>, AdmissionError> {
    let definitions = module.definitions();
    let source = &module.lowered.source;
    let mut by_id = HashMap::default();
    for schema in schemas {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if by_id.insert(schema.declaration, schema).is_some() {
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
        let id = *module
            .declarations
            .definition(ResolvedName::NativeType(declaration.id))
            .ok_or(AdmissionError::InvalidModule("missing Host type identity"))?;
        let identity = definitions
            .resolve(id)
            .map_err(|_| AdmissionError::InvalidModule("invalid Host type identity"))?;
        let schema = by_id
            .remove(&id)
            .ok_or_else(|| AdmissionError::MissingHostSchema(identity.to_path()))?;
        let checked = module
            .aggregates
            .native_type(&id)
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
            || !type_definition_valid(ty, id, cancel, definitions)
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
                                definitions,
                                &module.aggregates.normalize_type(definitions, &checked.ty),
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
        .map(|schema| schema.declaration)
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
                && !field_paths.insert((path.root, &path.segments))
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
    let check = NativeContractCheck {
        declarations: &module.declarations,
        catalog: &module.aggregates,
        cancel,
    };
    let mut result = HashMap::default();
    for mut native in callables {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let id = native.declaration;
        if FoundationNative::for_id(id, module.definitions()).is_some() {
            return Err(AdmissionError::InvalidModule(
                "reserved Native binding cannot take provider evidence",
            ));
        }
        let (header, typed) = authored_native(
            &module.lowered,
            &module.declarations,
            module.signatures.facts(),
            id,
        )?;
        let definitions = module.definitions();
        let expected = project_declared_signature(id, typed, definitions, cancel)?;
        if native.function
            != (FnDecl {
                host_policy: native.function.host_policy.clone(),
                method_policy: native.function.method_policy,
                ..expected
            })
        {
            return Err(AdmissionError::InvalidModule(
                "Native declaration and provider signature disagree",
            ));
        }
        let mut diagnostics = DiagnosticBuffer::default();
        check.validate(
            typed,
            trait_self_owner(check.declarations, header.id, check.catalog),
            &native.callable_requirements,
            native.concrete_result.as_ref(),
            header.origin.diagnostic_span(),
            &mut diagnostics,
        );
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if !diagnostics.is_empty() {
            return Err(AdmissionError::InvalidModule(
                "Native callable requirements or concrete result are not proven",
            ));
        }
        let checked_body =
            module
                .typed
                .signatures()
                .function(header.id)
                .ok_or(AdmissionError::InvalidModule(
                    "missing normalized Native signature",
                ))?;
        let abi = project_signature(module, id, header, checked_body, cancel)?;
        let abi = FnDecl {
            host_policy: native.function.host_policy.clone(),
            method_policy: native.function.method_policy,
            ..abi
        };
        if abi != native.function {
            native.function = abi;
            validate_native_records(module, slice::from_ref(&native), definitions, cancel)?;
        }
        result.insert(id, native);
    }
    for function in &module.lowered.module.functions {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if !matches!(function.implementation, FunctionImplementation::Native(_)) {
            continue;
        }
        let id = module
            .declarations
            .definition(ResolvedName::Function(function.id))
            .ok_or(AdmissionError::InvalidModule(
                "missing authored Native identity",
            ))?;
        // These owner-local operations have an independent Runtime contract, not
        // provider evidence or a source-bundle exemption.
        if let Some(reserved) = FoundationNative::for_id(*id, module.definitions()) {
            let typed = module.typed.signatures().function(function.id).ok_or(
                AdmissionError::InvalidModule("missing normalized Native signature"),
            )?;
            let declaration = NativeDeclaration {
                declaration: *id,
                function: project_signature(module, *id, function, typed, cancel)?,
                path_operation: None,
                concrete_result: None,
                callable_requirements: Vec::new(),
            };
            if function.visibility != Visibility::Private
                || !reserved.declaration_matches(&declaration, module.definitions())
            {
                return Err(AdmissionError::InvalidModule(
                    "reserved Native declaration and runtime ABI disagree",
                ));
            }
        } else if !result.contains_key(id) {
            let path = module
                .definitions()
                .resolve(*id)
                .map_err(|_| AdmissionError::InvalidModule("invalid authored Native identity"))?
                .to_path();
            return Err(AdmissionError::MissingNativeEvidence(path));
        }
    }
    Ok(result)
}
