//! Closed type arguments retain the lexical scope that supplied their layouts.
use kagari_base::identity::references::{DefinitionReferenceError, DefinitionReferences};
use kagari_types::ty::{GenericParam, Ty, TyKind, validation::types_in_scope};
#[cfg(test)]
mod identity_tests;
mod nominal;
pub(crate) mod variants;
use crate::{
    Runtime,
    error::{RuntimeError, reason::CancellationReason},
    frame::types::{
        arguments::variants::PreparedEnumMember,
        bindings::TypeBindings,
        compatibility::{TypeIdentity, TypeView},
    },
    host::HostRegistryId,
    module::{
        EnumVariantRef, ExecutableModule, inventory::LexicalDefinitions,
        layout_admission::NominalAdmission,
    },
};
use std::{
    slice,
    sync::{Arc, OnceLock},
};

#[derive(Debug, Clone)]
pub struct TypeArgument {
    data: Arc<TypeArgumentData>,
}

#[derive(Debug)]
struct TypeArgumentData {
    registry: Option<HostRegistryId>,
    ty: Ty,
    origin: Option<Arc<TypeOrigin>>,
    parameters: OnceLock<Result<Vec<TypeArgument>, RuntimeError>>,
    variants: OnceLock<Result<Vec<PreparedEnumMember>, RuntimeError>>,
    identity: OnceLock<Option<Arc<TypeIdentity>>>,
    admission: OnceLock<Box<NominalAdmission>>,
}

#[derive(Debug)]
struct TypeOrigin {
    expression: Ty,
    scope: Arc<TypeScope>,
}

#[derive(Debug)]
struct TypeScope {
    owner: ExecutableModule,
    environment: Option<Arc<TypeBindings>>,
}

#[derive(Debug, Clone)]
pub(crate) struct ScopedSignature {
    pub(crate) params: Vec<TypeArgument>,
    pub(crate) result: TypeArgument,
}

impl TypeArgument {
    pub(crate) fn view<'a>(&'a self, owner: &'a ExecutableModule) -> TypeView<'a> {
        match &self.data.origin {
            Some(origin) => TypeView::prepared(
                &origin.expression,
                &self.data.ty,
                &origin.scope.owner,
                origin.scope.environment.as_deref(),
            ),
            None => TypeView::prepared(&self.data.ty, &self.data.ty, owner, None),
        }
    }

    /// Exact immutable type/provenance identity, prepared once per supplied argument.
    pub(crate) fn identity(&self, fallback: &ExecutableModule) -> Option<Arc<TypeIdentity>> {
        // Arguments without origins contain no nominal layouts, so their identity
        // is independent of the fallback. Nominal arguments retain their own scope.
        self.data
            .identity
            .get_or_init(|| self.view(fallback).identity().map(Arc::new))
            .clone()
    }

    pub(crate) fn derive(
        &self,
        runtime: &Runtime,
        fallback: &ExecutableModule,
        derive: impl FnOnce(&Ty) -> Option<Ty>,
    ) -> Result<Self, RuntimeError> {
        let (expression, owner, environment) = match &self.data.origin {
            Some(origin) => (
                &origin.expression,
                &origin.scope.owner,
                origin.scope.environment.clone(),
            ),
            None => (&self.data.ty, fallback, None),
        };
        let view = TypeView::new(expression, owner, environment.as_deref())
            .normalized()
            .ok_or_else(|| RuntimeError::module_validation("derived type scope"))?;
        let ty = derive(view.ty)
            .ok_or_else(|| RuntimeError::module_validation("derived type expression"))?;
        runtime
            .type_arguments(
                view.owner,
                view.environment.cloned().map(Arc::new),
                slice::from_ref(&ty),
            )?
            .pop()
            .ok_or_else(|| RuntimeError::module_validation("derived type scope"))
    }

    pub(crate) fn parameter(
        &self,
        runtime: &Runtime,
        fallback: &ExecutableModule,
        index: usize,
    ) -> Result<Self, RuntimeError> {
        self.validate(runtime)?;
        self.data
            .parameters
            .get_or_init(|| {
                (0..)
                    .map_while(|position| type_parameter(self.ty(), position).map(|_| position))
                    .map(|position| {
                        self.derive(runtime, fallback, |ty| {
                            type_parameter(ty, position).cloned()
                        })
                    })
                    .collect()
            })
            .as_ref()
            .map_err(Clone::clone)?
            .get(index)
            .cloned()
            .ok_or_else(|| RuntimeError::module_validation("derived type parameter"))
    }

    pub(crate) fn prepared_variants(
        &self,
        prepare: impl FnOnce() -> Result<Vec<EnumVariantRef>, RuntimeError>,
    ) -> Result<&[PreparedEnumMember], RuntimeError> {
        let variants = self
            .data
            .variants
            .get_or_init(|| {
                prepare()?
                    .into_iter()
                    .map(PreparedEnumMember::new)
                    .collect()
            })
            .as_deref()
            .map_err(Clone::clone)?;
        if self.data.admission.get().is_none()
            && let Some(admission) = variants
                .first()
                .and_then(|member| NominalAdmission::enumeration(member.layout()))
        {
            let _ = self.data.admission.set(Box::new(admission));
        }
        Ok(variants)
    }

    pub fn ty(&self) -> &Ty {
        &self.data.ty
    }

    pub(crate) fn has_origin(&self) -> bool {
        self.data.origin.is_some()
    }

    pub(crate) fn validate(&self, runtime: &Runtime) -> Result<(), RuntimeError> {
        if self
            .data
            .registry
            .is_some_and(|registry| registry != runtime.host.owner())
        {
            return Err(RuntimeError::module_validation(
                "foreign type argument registry",
            ));
        }
        if let Some(origin) = &self.data.origin
            && !origin.scope.owner.belongs_to(runtime.host.owner())
        {
            return Err(RuntimeError::module_validation(
                "foreign type argument scope",
            ));
        }
        // Literal references were checked against the supplying generation, and
        // substituted arguments already carried their own admitted provenance.
        Ok(())
    }

    pub(crate) fn validate_for(
        &self,
        runtime: &Runtime,
        owner: &ExecutableModule,
    ) -> Result<(), RuntimeError> {
        self.validate(runtime)?;
        if !self.view(owner).belongs_to_installation(owner) {
            return Err(RuntimeError::module_validation(
                "type argument belongs to another installation",
            ));
        }
        Ok(())
    }
}

pub(crate) fn type_parameter(ty: &Ty, index: usize) -> Option<&Ty> {
    match ty.kind() {
        TyKind::Struct(nominal)
        | TyKind::Enum(nominal)
        | TyKind::NativeObject(nominal)
        | TyKind::Trait(nominal) => nominal.arguments.get(index),
        TyKind::Tuple(items) => items.get(index),
        TyKind::Array(item) | TyKind::Range(item, _) if index == 0 => Some(item),

        _ => None,
    }
}

impl Runtime {
    /// Prepare concrete scoped arguments against a specific loaded generation.
    /// Literal declarations must be admitted by that generation; publishing a
    /// new type cannot authorize its use in a retained older owner.
    pub fn resolve_type_arguments(
        &self,
        owner: &ExecutableModule,
        types: &[Ty],
    ) -> Result<Vec<TypeArgument>, RuntimeError> {
        self.type_arguments(owner, None, types)
    }

    pub(crate) fn type_arguments(
        &self,
        owner: &ExecutableModule,
        environment: Option<Arc<TypeBindings>>,
        types: &[Ty],
    ) -> Result<Vec<TypeArgument>, RuntimeError> {
        let invalid = || RuntimeError::module_validation("type argument scope");
        // Reified types own immutable metadata, not executable module instances.
        if !owner.belongs_to(self.host.owner())
            || environment
                .as_ref()
                .is_some_and(|facts| !facts.belongs_to(owner))
        {
            return Err(invalid());
        }
        let mut scope = None;
        let mut definitions = LexicalDefinitions::new(owner);
        let options = self.execution_options();
        let cancel = &options.cancellation;
        let mut arguments = Vec::with_capacity(types.len());
        for expression in types {
            if !expression.within_wire_limits() {
                return Err(invalid());
            }
            // Check the lexical expression *before* substitution. An argument
            // can legitimately bring a newer nominal via a bound parameter; it
            // cannot make the same name legal as a literal in this expression.
            expression
                .visit_definition_ids(
                    &mut |id| {
                        if definitions.contains(id) {
                            Ok(())
                        } else {
                            Err(DefinitionReferenceError::InvalidContract)
                        }
                    },
                    cancel,
                )
                .map_err(reference_error)?;
            if let TyKind::Parameter(GenericParam {
                owner: binder,
                position,
            }) = expression.kind()
            {
                let argument = environment
                    .as_ref()
                    .and_then(|environment| environment.argument_for(owner, binder, *position))
                    .ok_or_else(invalid)?;
                argument.validate_for(self, owner)?;
                arguments.push(argument.clone());
                continue;
            }
            let ty = TypeView::new(expression, owner, environment.as_deref())
                .closed()
                .ok_or_else(invalid)?
                .into_owned();
            if !ty.is_concrete() || !types_in_scope([&ty], &[], cancel) {
                return Err(invalid());
            }
            let mut registry = None;
            ty.visit_definition_ids(
                &mut |_| {
                    registry = Some(self.host.owner());
                    Ok(())
                },
                cancel,
            )
            .map_err(reference_error)?;
            let origin = if registry.is_some() {
                let scope = match &scope {
                    Some(scope) => Arc::clone(scope),
                    None => {
                        let prepared = Arc::new(TypeScope {
                            owner: owner.clone(),
                            environment: environment.clone(),
                        });
                        scope = Some(prepared.clone());
                        prepared
                    }
                };
                Some(Arc::new(TypeOrigin {
                    expression: expression.clone(),
                    scope,
                }))
            } else {
                None
            };
            let argument = TypeArgument {
                data: Arc::new(TypeArgumentData {
                    registry,
                    ty,
                    origin,
                    parameters: OnceLock::new(),
                    variants: OnceLock::new(),
                    identity: OnceLock::new(),
                    admission: OnceLock::new(),
                }),
            };
            // Prepare immutable nominal meaning at type application, before a
            // value matcher or a closed native kernel consumes this argument.
            argument.validate_for(self, owner)?;
            argument.prepare_admission(self, owner);
            arguments.push(argument);
        }
        Ok(arguments)
    }
}

fn reference_error(error: DefinitionReferenceError) -> RuntimeError {
    match error {
        DefinitionReferenceError::Cancelled => CancellationReason::ExecutionCancelled.into(),
        DefinitionReferenceError::LimitExceeded => {
            RuntimeError::resource_limit("type argument references")
        }
        DefinitionReferenceError::InvalidContract => {
            RuntimeError::module_validation("unadmitted type declaration in supplying generation")
        }
    }
}
