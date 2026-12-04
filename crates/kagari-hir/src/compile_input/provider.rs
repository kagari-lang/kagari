//! Callback-free provider records projected from ordinary checked signatures.

use crate::{
    aggregates::{AggregateCatalog, FieldSignature},
    analysis::signatures::{FileSignatures, SignatureSnapshot},
    compile_input::{
        declarations::ImplementationInput,
        native::{authored_native, project_declared_signature},
        program::SourceInputError,
    },
    hir::{
        ids::FunctionId,
        item::{
            behavior::{Impl, TraitDef as HirTrait},
            function::{FunctionImplementation as HirImplementation, FunctionKind},
        },
    },
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
    typeck::GenericBounds,
    types::{
        GenericParameterType, NominalType, TypeId,
        semantic::{lower_nominal_type, lower_type},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_source::{diagnostic::Severity, identity::FileId};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{
        AssociatedConstDef, AssociatedTypeDef, FieldDef, FnDecl, Param, TraitDef, TypeDef,
        TypeDefKind, VariantDef,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
        module::ImplDecl,
        native::{NativeStorageLayout, NativeTypeConstructor, language_type},
    },
    language::binding,
    ty::{GenericBound, GenericParam, NominalTy, Ty, substitution::TypeTransformError},
};
use std::collections::{BTreeMap, BTreeSet};

/// Local provider declarations in the retained signature snapshot's definition scope.
///
/// Impl IDs identify the authored blocks, not positions in `implementations`.
/// Only authored Native callables appear in `native_signatures`; an inherited
/// placement is represented by its impl header and the originating trait default.
/// Host policy values do not grant access and must be supplied separately for execution.
#[derive(Debug)]
pub struct ProviderModule {
    pub identity: ModuleIdentity,
    pub types: Vec<TypeDef>,
    pub traits: Vec<TraitDef>,
    pub implementations: Vec<(DefinitionId, ImplDecl)>,
    pub native_signatures: Vec<FnDecl>,
}

/// Projects the selected ordinary source modules in input order, without checking bodies.
///
/// Include each provider or ordinary dependency whose declaration contracts the
/// consumer needs. Source dependencies in `snapshot` participate in normalization
/// even when not selected for output; imports and re-exports do not create local
/// records. Use logical file IDs for inline modules.
///
/// Returns an error for cancellation, missing/duplicate modules, signature errors,
/// or facts that cannot be carried by the provider record (for example, an
/// associated constant initializer or a parameterized associated output in an impl).
/// This does not establish executable evidence or configure any Host capabilities.
pub fn project_provider_modules(
    snapshot: &SignatureSnapshot,
    files: impl IntoIterator<Item = FileId>,
    cancel: &CancellationToken,
) -> Result<Vec<ProviderModule>, SourceInputError> {
    check_cancel(cancel)?;
    let mut owners = BTreeSet::new();
    let selected = files
        .into_iter()
        .map(|id| {
            check_cancel(cancel)?;
            let file = snapshot
                .file(id)
                .ok_or(invalid("missing provider signature file"))?;

            if !owners.insert(file.source().module_identity()) {
                return Err(invalid("duplicate provider module"));
            }
            Ok(file)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if selected.is_empty() {
        return Ok(Vec::new());
    }

    let aggregates = snapshot.aggregate_catalog();
    for declaration in snapshot.declaration_snapshot().files() {
        check_cancel(cancel)?;
        let file = snapshot
            .file(declaration.source().id())
            .ok_or(invalid("missing provider closure signature file"))?;
        if file
            .diagnostics()
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return Err(invalid("provider source has signature diagnostics"));
        }
    }
    selected
        .into_iter()
        .map(|file| {
            let visible = aggregates
                .for_module(
                    file.source().module_identity(),
                    snapshot.module_graph(),
                    cancel,
                )
                .map_err(|_| SourceInputError::Cancelled)?;
            Projection {
                file,
                snapshot,
                catalog: &visible,
                cancel,
            }
            .module()
        })
        .collect()
}

struct Projection<'a, 'p> {
    file: &'a FileSignatures,
    snapshot: &'a SignatureSnapshot,
    catalog: &'p AggregateCatalog,
    cancel: &'p CancellationToken,
}

impl<'a> Projection<'a, '_> {
    fn module(&self) -> Result<ProviderModule, SourceInputError> {
        let module = &self.file.lowered().module;
        let identity = self.file.source().module_identity();
        let root = self
            .file
            .declarations()
            .root()
            .ok_or(invalid("missing provider module identity"))?;
        let mut natives = BTreeMap::new();
        for function in &module.functions {
            check_cancel(self.cancel)?;
            if matches!(function.implementation, HirImplementation::Native) {
                let id = self.definition(ResolvedName::Function(function.id))?;
                let (_, typed) = authored_native(
                    self.file.lowered(),
                    self.file.declarations(),
                    self.file.signatures().facts(),
                    &id,
                )?;
                let signature = project_declared_signature(&id, typed, self.cancel)?;
                if natives.insert(id, signature).is_some() {
                    return Err(invalid("duplicate checked Native identity"));
                }
            }
        }

        let types = self.types()?;
        let traits = module
            .traits
            .iter()
            .map(|header| self.trait_definition(header, &natives))
            .collect::<Result<Vec<_>, _>>()?;
        let implementations = module
            .impls
            .iter()
            .map(|header| self.implementation(root, header, &natives))
            .collect::<Result<Vec<_>, _>>()?;
        let native_signatures: Vec<_> = natives.into_values().collect();
        self.check_scope(&types)?;
        self.check_scope(&traits)?;
        self.check_scope(&native_signatures)?;
        for (_, implementation) in &implementations {
            self.check_scope(implementation)?;
        }
        check_cancel(self.cancel)?;
        Ok(ProviderModule {
            identity: identity.clone(),
            types,
            traits,
            implementations,
            native_signatures,
        })
    }

    fn types(&self) -> Result<Vec<TypeDef>, SourceInputError> {
        let module = &self.file.lowered().module;
        let mut types = Vec::new();
        for header in &module.structs {
            check_cancel(self.cancel)?;
            let id = self.definition(ResolvedName::Struct(header.id))?;
            let signature = self
                .catalog
                .structure(&id)
                .ok_or(invalid("missing checked struct"))?;
            types.push(TypeDef {
                name: header.name.clone(),
                kind: TypeDefKind::Struct,
                generic_params: parameters(&signature.generic_params),
                bounds: self.bounds(&signature.bounds)?,
                fields: self.fields(&signature.fields, header.fields.len())?,
                variants: vec![],
            });
        }
        for header in &module.enums {
            check_cancel(self.cancel)?;
            let id = self.definition(ResolvedName::Enum(header.id))?;
            let signature = self
                .catalog
                .enumeration(&id)
                .ok_or(invalid("missing checked enum"))?;
            if header.variants.len() != signature.variants.len() {
                return Err(invalid("incomplete checked enum variants"));
            }
            let variants = signature
                .variants
                .iter()
                .map(|variant| {
                    check_cancel(self.cancel)?;
                    Ok(VariantDef {
                        name: variant.name.clone(),
                        payload: variant
                            .payload
                            .iter()
                            .map(|ty| self.value(ty, true))
                            .collect::<Result<_, _>>()?,
                        shape: variant.shape.clone(),
                        reports_failure: variant.reports_failure,
                    })
                })
                .collect::<Result<_, _>>()?;
            types.push(TypeDef {
                name: header.name.clone(),
                kind: TypeDefKind::Enum,
                generic_params: parameters(&signature.generic_params),
                bounds: self.bounds(&signature.bounds)?,
                fields: vec![],
                variants,
            });
        }
        for header in &module.native_types {
            check_cancel(self.cancel)?;
            if !header.trait_bounds.is_empty() {
                return Err(invalid(
                    "provider records cannot carry Native type requirements on Self",
                ));
            }
            let id = self.definition(ResolvedName::NativeType(header.id))?;
            let signature = self
                .catalog
                .native_type(&id)
                .filter(|signature| signature.is_host == header.is_host)
                .ok_or(invalid("missing checked Native type"))?;
            let kind = if signature.is_host {
                if !signature.generic_params.is_empty() || !signature.bounds.is_empty() {
                    return Err(invalid("unsupported generic or bounded Host type"));
                }
                TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::Opaque,
                    reflection: HostReflectionPolicy::Hidden,
                    path_access: PathAccess::None,
                })
            } else {
                native_type_kind(&id)
            };
            types.push(TypeDef {
                name: header.name.clone(),
                kind,
                generic_params: parameters(&signature.generic_params),
                bounds: self.bounds(&signature.bounds)?,
                fields: self.fields(&signature.fields, header.fields.len())?,
                variants: vec![],
            });
        }
        Ok(types)
    }

    fn fields(
        &self,
        fields: &[FieldSignature],
        expected: usize,
    ) -> Result<Vec<FieldDef>, SourceInputError> {
        if fields.len() != expected {
            return Err(invalid("incomplete checked fields"));
        }
        fields
            .iter()
            .map(|field| {
                Ok(FieldDef {
                    name: field.name.clone(),
                    ty: self.value(&field.ty, true)?,
                    visibility: field.visibility,
                    mutable: field.writeability.is_var(),
                    host_policy: None,
                })
            })
            .collect()
    }

    fn trait_definition(
        &self,
        header: &HirTrait,
        natives: &BTreeMap<DefinitionId, FnDecl>,
    ) -> Result<TraitDef, SourceInputError> {
        check_cancel(self.cancel)?;
        let id = self.definition(ResolvedName::Trait(header.id))?;
        let signature = self
            .catalog
            .trait_(&id)
            .ok_or(invalid("missing checked trait"))?;
        if signature.supertraits.len() != header.supertraits.len() {
            return Err(invalid("incomplete checked supertraits"));
        }
        let member_id = |kind, name| {
            self.file
                .declarations()
                .member(&id, kind, name, 0)
                .cloned()
                .ok_or(invalid("missing checked associated member identity"))
        };
        let associated_consts = header.associated_consts.iter().map(|member| {
            let declaration = member_id(DefinitionKind::Const, &member.name)?;
            let constant = signature.associated_consts.get(&declaration).ok_or(invalid("missing checked associated constant"))?;
            if member.initializer.is_some() || constant.initializer.is_some() {
                return Err(invalid("provider signature projection does not evaluate associated constant defaults"));
            }
            Ok(AssociatedConstDef { declaration, ty: self.value(&constant.ty, false)?, default_value: None })
        }).collect::<Result<_, _>>()?;
        let associated_types = header
            .associated_types
            .iter()
            .map(|member| {
                if member.ty.is_some() {
                    return Err(invalid("unsupported associated type default"));
                }
                let declaration = member_id(DefinitionKind::AssociatedType, &member.name)?;
                let checked = signature
                    .associated_types
                    .get(&declaration)
                    .ok_or(invalid("missing checked associated type"))?;
                let inputs = signature.associated_type_parameters.get(&declaration);
                if inputs.map_or(0, |inputs| inputs.parameters.len()) != member.generic_params.len()
                {
                    return Err(invalid("incomplete checked associated type parameters"));
                }
                let bounds = checked
                    .iter()
                    .map(|ty| self.interface(ty))
                    .collect::<Result<Vec<_>, _>>()?;
                let bounds =
                    NominalTy::normalize_bounds(bounds, self.cancel).map_err(bound_error)?;
                Ok(AssociatedTypeDef {
                    declaration,
                    generic_params: inputs
                        .map(|inputs| parameters(&inputs.parameters))
                        .unwrap_or_default(),
                    parameter_bounds: inputs
                        .map(|inputs| self.bounds(&inputs.bounds))
                        .transpose()?
                        .unwrap_or_default(),
                    bounds,
                })
            })
            .collect::<Result<_, _>>()?;
        let bounds = self.bounds(&signature.bounds)?;
        let methods = header
            .methods
            .iter()
            .map(|method| {
                let method_id = self.definition(ResolvedName::Function(method.function))?;
                let mut function =
                    self.method(&id, method.function, FunctionKind::TraitMethod, natives)?;
                // A nested trait method declares only its own binders and obligations.
                // The standalone Native template still carries the entire scope.
                for parameter in &function.generic_params {
                    let owner = parameter.owner.authored();
                    if owner != Some(&id) && owner != Some(&method_id) {
                        return Err(invalid("invalid checked trait method binder owner"));
                    }
                }
                function
                    .generic_params
                    .retain(|parameter| parameter.owner.authored() == Some(&method_id));
                for bound in &mut function.bounds {
                    if let Some(outer) = bounds.iter().find(|outer| outer.ty == bound.ty) {
                        bound
                            .constraints
                            .retain(|constraint| !outer.constraints.contains(constraint));
                    }
                }
                function
                    .bounds
                    .retain(|bound| !bound.constraints.is_empty());
                Ok(function)
            })
            .collect::<Result<_, _>>()?;
        Ok(TraitDef {
            name: header.name.clone(),
            generic_params: parameters(&signature.generic_params),
            supertraits: signature
                .supertraits
                .iter()
                .map(|ty| self.interface(ty))
                .collect::<Result<_, _>>()?,
            bounds,
            methods,
            associated_consts,
            associated_types,
            conversion_adapter: signature.conversion_adapter.clone(),
        })
    }

    fn implementation(
        &self,
        root: &DefinitionId,
        header: &Impl,
        natives: &BTreeMap<DefinitionId, FnDecl>,
    ) -> Result<(DefinitionId, ImplDecl), SourceInputError> {
        check_cancel(self.cancel)?;
        if !header.associated_consts.is_empty() {
            return Err(invalid(
                "provider implementation records cannot carry associated constant definitions",
            ));
        }
        let declarations = self.file.declarations();
        let id = declarations
            .impl_identity(header.id)
            .cloned()
            .ok_or(invalid("missing checked impl identity"))?;
        if id.parent() != Some(root) {
            return Err(invalid("provider implementation identity is not local"));
        }
        let input = if header.trait_ref.is_some() {
            let signature = self
                .catalog
                .implementation_signature(&id)
                .ok_or(invalid("missing checked trait implementation"))?;
            if !signature.associated_type_families.is_empty()
                || header
                    .associated_types
                    .iter()
                    .any(|member| !member.generic_params.is_empty())
            {
                return Err(invalid(
                    "provider implementation records cannot carry associated type families",
                ));
            }
            if signature.trait_type.associated_types.len() != header.associated_types.len() {
                return Err(invalid("incomplete checked associated type definitions"));
            }
            ImplementationInput::trait_implementation(signature)
        } else {
            if !header.associated_types.is_empty() {
                return Err(invalid("unsupported inherent associated type definitions"));
            }
            ImplementationInput::inherent(
                &self.file.lowered().module,
                header,
                declarations,
                self.file.signatures().facts().type_table(),
            )?
        };
        let methods = header
            .methods
            .iter()
            .map(|method| self.method(&id, method.function, FunctionKind::ImplMethod, natives))
            .collect::<Result<_, _>>()?;
        Ok((
            id,
            ImplDecl {
                for_type: self.value(input.receiver, true)?,
                trait_type: input.interface.map(|ty| self.interface(ty)).transpose()?,
                generic_params: parameters(&input.generic_params),
                bounds: self.bounds(&input.bounds)?,
                methods,
            },
        ))
    }

    fn method(
        &self,
        owner: &DefinitionId,
        function: FunctionId,
        kind: FunctionKind,
        natives: &BTreeMap<DefinitionId, FnDecl>,
    ) -> Result<FnDecl, SourceInputError> {
        check_cancel(self.cancel)?;
        let id = self.definition(ResolvedName::Function(function))?;
        let header = self
            .file
            .lowered()
            .module
            .functions
            .get(function.index())
            .filter(|header| header.id == function && header.kind == kind)
            .ok_or(invalid("missing authored method header"))?;
        if id.parent() != Some(owner) {
            return Err(invalid(
                "provider method identity does not belong to its owner",
            ));
        }
        if matches!(header.implementation, HirImplementation::Native) {
            return natives
                .get(&id)
                .cloned()
                .ok_or(invalid("missing authored Native method signature"));
        }
        let typed = self
            .file
            .signatures()
            .facts()
            .functions()
            .get(function.index())
            .filter(|typed| typed.id == function)
            .ok_or(invalid("missing checked method signature"))?;
        let implementation = match (&header.implementation, &typed.implementation) {
            (HirImplementation::Script(_), FunctionImplementation::Script) => {
                CallableImplementation::Script
            }
            (HirImplementation::Required, FunctionImplementation::Required)
                if kind == FunctionKind::TraitMethod =>
            {
                CallableImplementation::Required
            }
            _ => return Err(invalid("invalid checked method implementation")),
        };
        // Keep the declared projection of a trait method, rather than choosing a
        // blanket output before the method is applied to a receiver.
        let normalize = kind != FunctionKind::TraitMethod;
        let params = typed
            .params
            .iter()
            .map(|param| {
                Ok(Param {
                    name: param.name.clone(),
                    ty: self.value(&param.ty, normalize)?,
                    mutable: param.writeability.is_var(),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(FnDecl {
            name: typed.name.clone(),
            implementation,
            host_policy: None,
            method_policy: Default::default(),
            generic_params: parameters(&typed.generic_params),
            bounds: self.bounds(&typed.bounds)?,
            params,
            return_type: self.value(&typed.return_type, normalize)?,
        })
    }

    fn definition(&self, name: ResolvedName) -> Result<DefinitionId, SourceInputError> {
        self.file
            .declarations()
            .definition(name)
            .cloned()
            .ok_or(invalid("missing local provider declaration identity"))
    }

    fn value(&self, ty: &TypeId, normalize: bool) -> Result<Ty, SourceInputError> {
        check_cancel(self.cancel)?;
        let value = if normalize {
            self.catalog
                .canonical_value_type(&self.catalog.normalize_type(ty))
        } else {
            self.catalog.canonical_value_type(ty)
        };
        if value.is_unresolved() {
            return Err(invalid("unresolved provider value type"));
        }
        Ok(lower_type(&value))
    }

    fn interface(&self, ty: &NominalType) -> Result<NominalTy, SourceInputError> {
        check_cancel(self.cancel)?;
        let application = self.catalog.canonical_interface_application(ty);
        if application
            .arguments
            .iter()
            .chain(application.associated_types.values())
            .any(TypeId::is_unresolved)
        {
            return Err(invalid("unresolved provider trait application"));
        }
        Ok(lower_nominal_type(&application))
    }

    fn bounds(&self, bounds: &GenericBounds) -> Result<Vec<GenericBound>, SourceInputError> {
        let bounds = bounds
            .iter()
            .filter(|(_, constraints)| !constraints.is_empty())
            .map(|(ty, constraints)| {
                Ok(GenericBound {
                    ty: self.value(ty, false)?,
                    constraints: constraints
                        .iter()
                        .map(|ty| self.interface(ty))
                        .collect::<Result<_, _>>()?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        GenericBound::normalize(bounds, self.cancel).map_err(bound_error)
    }

    fn check_scope(&self, record: &impl DefinitionReferences) -> Result<(), SourceInputError> {
        record
            .visit_definition_ids(
                &mut |id| {
                    if self.catalog.includes_module(id.module())
                        && self
                            .snapshot
                            .module_graph()
                            .node(id.module())
                            .and_then(|node| self.snapshot.file(node.file))
                            .is_some_and(|file| file.declarations().owns_definition(id))
                    {
                        Ok(())
                    } else {
                        Err(DefinitionReferenceError::InvalidContract)
                    }
                },
                self.cancel,
            )
            .map_err(SourceInputError::invalid_evidence)
    }
}

fn native_type_kind(id: &DefinitionId) -> TypeDefKind {
    if let Some(constructor) = NativeTypeConstructor::from_definition(id) {
        return TypeDefKind::Native(constructor);
    }
    // The portable storage tag does not supply or authorize an installed layout.
    let layout = if binding::matches(id, &binding::future_declaration()) {
        NativeStorageLayout::Future
    } else if language_type(id, "kagari-core", "task", "Task") {
        NativeStorageLayout::Task
    } else if language_type(id, "kagari-core", "task", "TaskScope") {
        NativeStorageLayout::TaskScope
    } else {
        NativeStorageLayout::Opaque
    };
    TypeDefKind::NativeStorage(layout)
}

fn bound_error(error: TypeTransformError) -> SourceInputError {
    match error {
        TypeTransformError::Cancelled => SourceInputError::Cancelled,
        TypeTransformError::LimitExceeded => invalid("provider bounds exceed portable type limits"),
        TypeTransformError::InvalidContract => invalid("invalid checked provider bounds"),
    }
}

fn parameters(parameters: &[GenericParameterType]) -> Vec<GenericParam> {
    parameters
        .iter()
        .map(|param| GenericParam {
            owner: param.owner.clone(),
            position: param.position,
        })
        .collect()
}

fn invalid(reason: &'static str) -> SourceInputError {
    SourceInputError::InvalidModule(reason)
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), SourceInputError> {
    cancel.check().map_err(|_| SourceInputError::Cancelled)
}

#[cfg(test)]
mod tests;
