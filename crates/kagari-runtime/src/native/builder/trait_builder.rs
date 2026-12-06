//! A trait declaration is a Kagari contract, independent of any Rust trait.
use crate::{
    error::RuntimeError,
    native::{
        adapter::NativeAdapter,
        binding::{NativeBinding, NativeResult},
        builder::ModuleBuilder,
        declarations::{CallableRequirement, FunctionBuilder, MethodDecl, normalize_bounds},
        types::{AppliedTrait, FunctionRef, ParameterRef, TraitRef, Type},
    },
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::declarations::{TraitDef, module::ModuleDecl};
use kagari_types::{
    declaration::AssociatedTypeDef,
    language::operation::NativeCallableRequirement,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use std::{collections::BTreeMap, fmt, sync::Arc};

mod defaults;

pub struct TraitBuilder<'module> {
    module: &'module mut ModuleBuilder,
    id: DefinitionId,
    declaration: TraitDef,
    parameter_names: Vec<String>,
    method_parameters: BTreeMap<DefinitionId, Vec<String>>,
    requirements: BTreeMap<DefinitionId, Vec<NativeCallableRequirement>>,
    documentation: BTreeMap<DefinitionId, String>,
    defaults: BTreeMap<DefinitionId, NativeBinding>,
    concrete_results: BTreeMap<DefinitionId, Ty>,
}

impl<'module> TraitBuilder<'module> {
    pub(crate) fn new(module: &'module mut ModuleBuilder, name: String) -> NativeResult<Self> {
        let id = module.definition(DefinitionKind::Trait, &name)?;
        Ok(Self {
            module,
            id,
            declaration: TraitDef {
                conversion_adapter: None,
                name,
                supertraits: vec![],
                generic_params: vec![],
                bounds: vec![],
                methods: vec![],
                associated_types: vec![],
                associated_consts: vec![],
            },
            parameter_names: vec![],
            method_parameters: BTreeMap::new(),
            requirements: BTreeMap::new(),
            documentation: BTreeMap::new(),
            defaults: BTreeMap::new(),
            concrete_results: BTreeMap::new(),
        })
    }

    /// Set the complete trait-level Markdown documentation.
    pub fn documentation(&mut self, text: impl Into<String>) {
        self.documentation.insert(self.id.clone(), text.into());
    }

    /// Document an already declared associated type; names are checked against ownership.
    pub fn associated_type_documentation(
        &mut self,
        name: &str,
        text: impl Into<String>,
    ) -> NativeResult<()> {
        let id = self
            .id
            .child(DefinitionKind::AssociatedType, name, 0)
            .map_err(conflict)?;
        if !self
            .declaration
            .associated_types
            .iter()
            .any(|member| member.declaration == id)
        {
            return Err(RuntimeError::metadata_conflict(
                "unknown associated type documentation target",
            ));
        }
        self.documentation.insert(id, text.into());
        Ok(())
    }

    pub fn type_parameter(&mut self, name: impl Into<String>) -> NativeResult<ParameterRef> {
        let name = name.into();
        if self.parameter_names.contains(&name) {
            return Err(RuntimeError::metadata_conflict("duplicate trait parameter"));
        }
        let parameter = GenericParam {
            owner: (&self.id).into(),
            position: self.parameter_names.len(),
        };
        self.parameter_names.push(name);
        self.declaration.generic_params.push(parameter.clone());
        Ok(ParameterRef {
            ty: Type::from_semantic(parameter.as_type()),
        })
    }

    pub fn receiver(&self) -> NativeResult<Type> {
        Ok(Type::from_semantic(Ty::self_type(self.id.clone())))
    }

    /// Refer to an operation on this default body's actual receiver. The final
    /// declaration, including any later method edits, is checked at installation.
    pub fn operation(&self, method: &FunctionRef) -> NativeResult<CallableRequirement> {
        if !self.declaration.methods.iter().any(|signature| {
            ModuleDecl::method_id(&self.id, &signature.signature.name).ok()
                == Some(method.id.clone())
        }) {
            return Err(RuntimeError::metadata_conflict(
                "unknown trait method declaration",
            ));
        }
        Ok(CallableRequirement {
            requirement: NativeCallableRequirement {
                receiver: Ty::self_type(self.id.clone()),
                interface: NominalTy {
                    declaration: self.id.clone(),
                    arguments: self
                        .declaration
                        .generic_params
                        .iter()
                        .map(GenericParam::as_type)
                        .collect(),
                    associated_types: BTreeMap::new(),
                },
                member: method.id.clone(),
                arguments: vec![],
            },
        })
    }

    pub fn parent(&mut self, parent: AppliedTrait) -> NativeResult<()> {
        let TyKind::Trait(parent) = parent.ty().abi().clone().into_kind() else {
            unreachable!("trait input")
        };
        self.declaration.supertraits.push(parent);
        Ok(())
    }

    pub fn associated_type(
        &mut self,
        name: &str,
        bounds: impl IntoIterator<Item = AppliedTrait>,
    ) -> NativeResult<Type> {
        let id = self
            .id
            .child(DefinitionKind::AssociatedType, name, 0)
            .map_err(conflict)?;
        if self
            .declaration
            .associated_types
            .iter()
            .any(|member| member.declaration == id)
        {
            return Err(RuntimeError::metadata_conflict(
                "duplicate associated type declaration",
            ));
        }
        self.declaration.associated_types.push(AssociatedTypeDef {
            declaration: id.clone(),
            generic_params: vec![],
            parameter_bounds: vec![],
            bounds: bounds
                .into_iter()
                .map(|bound| {
                    let TyKind::Trait(bound) = bound.ty().abi().clone().into_kind() else {
                        unreachable!("trait input")
                    };
                    Ok(bound)
                })
                .collect::<NativeResult<_>>()?,
        });
        let interface: Vec<_> = self
            .declaration
            .generic_params
            .iter()
            .map(GenericParam::as_type)
            .collect();
        Ok(Type::from_semantic(Ty::new(TyKind::Projection {
            receiver: Box::new(Ty::self_type(self.id.clone())),
            interface: Box::new(NominalTy {
                declaration: self.id.clone(),
                arguments: interface,
                associated_types: BTreeMap::new(),
            }),
            member: id,
            arguments: vec![],
        })))
    }

    pub fn define_method(&mut self, mut declaration: MethodDecl) -> NativeResult<FunctionRef> {
        if self
            .declaration
            .methods
            .iter()
            .any(|method| method.signature.name == declaration.signature.name)
        {
            return Err(RuntimeError::metadata_conflict(
                "duplicate trait method declaration",
            ));
        }
        let receiver = self.receiver()?;
        let id = self
            .id
            .child(DefinitionKind::Method, &declaration.signature.name, 0)
            .map_err(conflict)?;
        if let Some(text) = declaration.signature.documentation.take() {
            self.documentation.insert(id.clone(), text);
        }
        self.declaration.methods.push(declaration.lower(receiver)?);
        Ok(FunctionRef { id })
    }

    /// Configure method-local binders, bounds and the operations used by a default.
    pub fn method<T>(
        &mut self,
        method: &FunctionRef,
        configure: impl FnOnce(&mut FunctionBuilder<'_>) -> NativeResult<T>,
    ) -> NativeResult<T> {
        let signature = self
            .declaration
            .methods
            .iter_mut()
            .find(|signature| {
                ModuleDecl::method_id(&self.id, &signature.signature.name).ok()
                    == Some(method.id.clone())
            })
            .ok_or_else(|| RuntimeError::metadata_conflict("unknown trait method declaration"))?;
        let result = configure(&mut FunctionBuilder {
            id: method.id.clone(),

            concrete_results: &mut self.concrete_results,
            signature,
            requirements: self.requirements.entry(method.id.clone()).or_default(),
            names: self.method_parameters.entry(method.id.clone()).or_default(),
        })?;
        normalize_bounds(signature)?;
        Ok(result)
    }

    /// Bind a default body against its declared signature through the common
    /// adapter. Portable templates derive their binders from this same member.
    pub fn bind<M, R>(
        &mut self,
        method: FunctionRef,
        entry: impl NativeAdapter<M, R>,
    ) -> NativeResult<()> {
        let signature = self
            .declaration
            .methods
            .iter()
            .find(|signature| {
                ModuleDecl::method_id(&self.id, &signature.signature.name).ok()
                    == Some(method.id.clone())
            })
            .ok_or_else(|| RuntimeError::metadata_conflict("unknown trait method declaration"))?;
        let mut binding = entry.prepare(signature, &self.module.providers)?;
        binding.check_policies(signature)?;
        if self.defaults.contains_key(&method.id) {
            return Err(RuntimeError::metadata_conflict(
                "duplicate trait default binding",
            ));
        }
        // Lowering gives the body a private function identity. Requirement
        // tokens continue to name the authored trait method.
        binding.requirement_owner = Some(method.id.clone());
        self.defaults.insert(method.id, binding);
        Ok(())
    }

    pub fn finish(mut self) -> NativeResult<TraitRef> {
        if self
            .module
            .declaration
            .traits
            .iter()
            .any(|contract| contract.name == self.declaration.name)
        {
            return Err(RuntimeError::metadata_conflict(
                "duplicate trait declaration",
            ));
        }
        self.lower_defaults()?;
        let result = TraitRef {
            id: self.id.clone(),

            contract: Arc::new(self.declaration.clone()),
        };
        self.module
            .providers
            .insert(self.id.clone(), self.declaration.clone())?;
        Arc::make_mut(&mut self.module.providers.documentation).extend(self.documentation.clone());
        self.module
            .declaration
            .documentation
            .extend(self.documentation);
        self.module.declaration.traits.push(self.declaration);
        Ok(result)
    }
}

fn conflict(message: impl fmt::Display) -> RuntimeError {
    RuntimeError::metadata_conflict(message.to_string())
}
