//! Offline generation of built-in executable evidence from checked, authored source.

#[cfg(all(test, feature = "stdlib"))]
mod candidate;
pub(super) mod compact;
mod map;

use crate::{
    CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        source_bindings::{NativeSelectors, NativeTarget, check_bindings},
        source_providers::{binding_error, provider_projection_error},
    },
    error::EmbeddingError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        native::NativeStorageLayout,
        verify::{type_definition_valid, validate_native_declarations},
    },
    native_import::foundation::FoundationNative,
};
use kagari_runtime::native::bundled::{NativeModule, RequirementCatalog, Target};
use kagari_sema::{compile_input::provider::project_provider_modules, db::SemanticDb};
use kagari_source::source_database::SourceSnapshot;
use kagari_types::{declaration::TypeKind, language::binding::future_declaration};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    sync::Arc,
};

/// Source-free Compact image and the selector map for its exact executable.
#[doc(hidden)]
pub struct CompactImage {
    pub stem: &'static str,
    pub bytes: Vec<u8>,
    pub map: String,
}

/// Build the bundled provider pairs offline from their authored sources.
#[doc(hidden)]
pub fn generate_compact(
    core_only: bool,
    cancel: &CancellationToken,
) -> CompileResult<Vec<CompactImage>> {
    compact::generate(core_only, cancel)
}

struct SealedProviders {
    evidence: Arc<[ExecutableModule]>,
    targets: Vec<(Target, DefinitionId)>,
}

fn seal_image_providers<'a>(
    analysis: &mut SemanticDb,
    source: &SourceSnapshot,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
    inventory: Vec<(ModuleIdentity, NativeModule)>,
    cancel: &CancellationToken,
) -> CompileResult<SealedProviders> {
    let captured_file = |owner: &ModuleIdentity| {
        source.module(owner).ok_or_else(|| EmbeddingError::Source {
            message: format!("missing built-in image source owner: {owner}"),
        })
    };
    let mut declarations = Vec::new();
    for (owner, _) in &inventory {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let file = captured_file(owner)?;
        declarations
            .push(ModuleDecl::from_source(owner.clone(), file.text()).map_err(source_error)?);
    }
    let selectors = declarations
        .iter()
        .zip(&inventory)
        .map(|(declaration, (_, module))| {
            let mut selectors = NativeSelectors::new(declaration);
            for binding in &module.bindings {
                let target = match &binding.target {
                    Target::Function(name) => NativeTarget::Function { name },
                    Target::Method { header, method } => {
                        NativeTarget::ImplMethod { header, method }
                    }
                };
                selectors.push(target).map_err(binding_error)?;
            }
            Ok(selectors)
        })
        .collect::<CompileResult<Vec<_>>>()?;
    let (signatures, checked) =
        check_bindings(analysis, source.clone(), selectors, cancel).map_err(binding_error)?;
    let mut files = Vec::new();
    for owner in owners {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        files.push(captured_file(owner)?.id());
    }
    let modules =
        project_provider_modules(&signatures, files, cancel).map_err(provider_projection_error)?;

    let mut evidence = BTreeMap::new();
    let mut trait_headers = Vec::new();
    let mut native_signatures = BTreeMap::new();
    let task_owner = ModuleIdentity::new("kagari-core", ["task"]).expect("bundled task owner");
    let task_root = DefinitionId::root(task_owner).map_err(source_error)?;
    let mut task_storage = ["Task", "TaskScope"]
        .map(|name| task_root.child(DefinitionKind::NativeType, name, 0))
        .into_iter()
        .collect::<Result<BTreeSet<_>, _>>()
        .map_err(source_error)?;
    let mut storage = BTreeSet::new();
    for (owner, module) in &inventory {
        for binding in &module.storage {
            if binding.declaration().module() != owner {
                return Err(source_error("Native storage belongs to a different module"));
            }
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if !storage.insert(binding.declaration()) {
                return Err(source_error("duplicate Native storage binding"));
            }
        }
    }
    let future = future_declaration();
    for module in modules {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let root = DefinitionId::root(module.identity).map_err(source_error)?;
        for header in module.traits {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let id = root
                .child(DefinitionKind::Trait, &header.name, 0)
                .map_err(source_error)?;
            trait_headers.push((id, header));
        }
        for (id, header) in module.native_signatures {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if FoundationNative::for_id(&id).is_none()
                && native_signatures.insert(id, header.signature).is_some()
            {
                return Err(source_error("duplicate checked Native declaration"));
            }
        }
        for header in module.types {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            match header.kind {
                TypeKind::NativeStorage => {
                    let id = root
                        .child(DefinitionKind::NativeType, &header.name, 0)
                        .map_err(source_error)?;
                    if id == future {
                        continue;
                    }
                    let selected = task_storage.remove(&id) || storage.remove(&id);
                    if !selected || !header.fields.is_empty() {
                        return Err(source_error(format_args!(
                            "unexpected Native storage {id:?}"
                        )));
                    }
                    let definition = TypeDef {
                        name: header.name,
                        kind: TypeDefKind::NativeStorage(NativeStorageLayout::from_definition(&id)),
                        generic_params: header.generic_params,
                        bounds: header.bounds,
                        fields: Vec::new(),
                        variants: header.variants,
                    };
                    if !type_definition_valid(&definition, &id, cancel) {
                        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                        return Err(source_error(format_args!("invalid Native storage {id:?}")));
                    }
                    executable_module(&mut evidence, id.module())
                        .native_storage
                        .push(TypeDeclaration {
                            declaration: id,
                            definition,
                        });
                }
                TypeKind::Host => return Err(source_error("unexpected bundled Host schema")),
                _ => {}
            }
        }
    }
    if !task_storage.is_empty() {
        return Err(source_error("missing checked Task storage declarations"));
    }
    if let Some(id) = storage.first() {
        return Err(source_error(format_args!(
            "missing checked Native storage {id:?}"
        )));
    }

    let registration_error = |error| {
        if cancel.check().is_err() {
            EmbeddingError::Cancelled
        } else {
            EmbeddingError::Registration { error }
        }
    };
    let requirements =
        RequirementCatalog::new(trait_headers, cancel).map_err(registration_error)?;
    let bindings = inventory
        .into_iter()
        .flat_map(|(_, module)| module.bindings);
    let mut targets = Vec::with_capacity(checked.len());
    // The checker returns one exact result per submitted selector, in submission order.
    for (selected, binding) in checked.into_iter().zip(bindings) {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let id = selected.id;
        if native_signatures.remove(&id).as_ref() != Some(&selected.signature) {
            return Err(source_error(format_args!(
                "unmatched checked Native declaration {id:?}"
            )));
        }
        let callable_requirements = match binding.requirements {
            Some(configure) => {
                configure(&selected.signature, &requirements).map_err(registration_error)?
            }
            None => Vec::new(),
        };
        targets.push((binding.target, id.clone()));
        let module = executable_module(&mut evidence, id.module());
        module.native_declarations.push(NativeDeclaration {
            function: FnDecl {
                signature: selected.signature,
                implementation: CallableImplementation::Native(id.clone()),
                host_policy: binding.host_policy,
                method_policy: Default::default(),
            },
            declaration: id,
            concrete_result: None,
            callable_requirements,
        });
    }
    if !native_signatures.is_empty() {
        return Err(source_error(
            "missing selectors for checked Native declarations",
        ));
    }
    for module in evidence.values_mut() {
        module
            .native_storage
            .sort_unstable_by(|a, b| a.declaration.cmp(&b.declaration));
        validate_native_declarations(&module.native_declarations, &module.identity, cancel)
            .map_err(|error| {
                if cancel.check().is_err() {
                    EmbeddingError::Cancelled
                } else {
                    source_error(error)
                }
            })?;
    }
    Ok(SealedProviders {
        evidence: evidence.into_values().collect(),
        targets,
    })
}

fn executable_module<'a>(
    evidence: &'a mut BTreeMap<ModuleIdentity, ExecutableModule>,
    owner: &ModuleIdentity,
) -> &'a mut ExecutableModule {
    evidence
        .entry(owner.clone())
        .or_insert_with(|| ExecutableModule {
            identity: owner.clone(),
            native_declarations: Vec::new(),
            native_storage: Vec::new(),
            host_schemas: Vec::new(),
            host_fields: Vec::new(),
        })
}

fn source_error(error: impl Debug) -> EmbeddingError {
    EmbeddingError::Source {
        message: format!("built-in image: {error:?}"),
    }
}
