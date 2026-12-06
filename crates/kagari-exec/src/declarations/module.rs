//! Authoritative native API declarations shared by compilation, installation and tooling.
use crate::declarations::{
    FnDecl, NativeDeclaration, TraitDef, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    names::ExportName,
    path::{HostPathDeclaration, NativePathOperation},
    script::ScriptExpr,
    verify::{function_valid, trait_valid, type_definition_valid, validate_native_declarations},
};
use kagari_types::{
    declaration::{self, DeclarationError},
    language::operation::NativeCallableRequirement,
    names::NameNamespace,
    ownership::owns_inherent_methods,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, TyKind,
        validation::{Parameters, native_bounds_valid, nominal_identity_valid, types_in_scope},
    },
};

use kagari_base::{
    cancellation::CancellationToken,
    identifier::is_identifier,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplDecl {
    pub generic_params: Vec<GenericParam>,
    /// Obligations inherited by every method's registered callable template.
    pub bounds: Vec<GenericBound>,
    pub trait_type: Option<NominalTy>,
    pub for_type: Ty,
    pub methods: Vec<FnDecl>,
}

impl ImplDecl {
    /// Copy the implementation header without executable bindings or policies.
    pub fn semantic(&self) -> declaration::ImplDecl {
        declaration::ImplDecl {
            generic_params: self.generic_params.clone(),
            bounds: self.bounds.clone(),
            trait_type: self.trait_type.clone(),
            for_type: self.for_type.clone(),
            methods: self.methods.iter().map(FnDecl::semantic).collect(),
        }
    }
}

/// Rust registration definitions own these records. Generated text is a projection.
/// The initial API supports native storage, traits, generic impls and free functions;
/// Free functions retain ordinary checked trait bounds and associated projections.
/// Impl and inherent-method bounds use the same checked declaration model.
/// Script defaults retain ordinary expression bodies and calls to declared helpers.
/// Method binders retain their own identities; associated type families remain deferred.
#[derive(Debug, Clone)]
pub struct ModuleDecl {
    /// Explicit source prelude supplied by this registration closure.
    pub prelude: bool,
    pub identity: ModuleIdentity,
    /// Installed script package spelling, independent of the canonical package ID.
    pub package_alias: Option<String>,
    /// Owning modules required by the checked registration closure. NativeApi
    /// derives these edges from actual traits, templates and implementation facts.
    pub dependencies: BTreeSet<ModuleIdentity>,
    pub types: Vec<TypeDef>,
    /// Explicit address-free manual path requirements over shared type schemas.
    /// Callback installation binds these contracts; declarations own no Rust data.
    pub paths: Vec<HostPathDeclaration>,
    /// Explicit operations keyed by callable declaration, not Rust binding identity.
    pub path_operations: BTreeMap<DefinitionId, NativePathOperation>,
    /// Enum owners whose variants are also explicitly exported at module scope.
    pub variant_exports: BTreeSet<String>,
    /// Public type/trait/variant aliases retain the identity of their owner.
    pub exports: BTreeMap<ExportName, DefinitionId>,
    pub traits: Vec<TraitDef>,
    pub implementations: Vec<ImplDecl>,
    pub functions: Vec<FnDecl>,
    /// Complete ordinary expression bodies for structured Script definitions.
    pub script_bodies: BTreeMap<DefinitionId, ScriptExpr>,
    /// Registered templates remain addressable by identity without public exports.
    pub private_functions: BTreeSet<DefinitionId>,
    /// Full Markdown overview of this installed module.
    pub module_documentation: String,
    pub documentation: BTreeMap<DefinitionId, String>,
    /// Ordered callback slots owned by each native declaration. The compiler
    /// specializes these requirements; generated source does not select targets.
    pub callable_requirements: BTreeMap<DefinitionId, Vec<NativeCallableRequirement>>,
    pub concrete_results: BTreeMap<DefinitionId, Ty>,
}

impl ModuleDecl {
    pub fn new(identity: ModuleIdentity) -> Self {
        Self {
            prelude: false,
            package_alias: None,
            identity,
            dependencies: BTreeSet::new(),
            types: vec![],
            paths: vec![],
            path_operations: BTreeMap::new(),
            variant_exports: BTreeSet::new(),
            exports: BTreeMap::new(),
            traits: vec![],
            implementations: vec![],
            functions: vec![],
            script_bodies: BTreeMap::new(),
            private_functions: BTreeSet::new(),
            module_documentation: String::new(),
            documentation: BTreeMap::new(),
            callable_requirements: BTreeMap::new(),
            concrete_results: BTreeMap::new(),
        }
    }

    fn declaration_count_valid(&self) -> bool {
        self.path_operations.len() <= 4096
            && self
                .types
                .len()
                .saturating_add(self.traits.len())
                .saturating_add(self.functions.len())
                .saturating_add(self.implementations.len())
                .saturating_add(self.paths.len())
                <= 4096
    }

    /// Checks the receiver's permitted inherent implementation module.
    pub fn owns_inherent_receiver(
        &self,
        receiver: &Ty,
        owner: &impl Fn(&Ty) -> Option<ModuleIdentity>,
    ) -> bool {
        owns_inherent_methods(&self.identity, owner(receiver))
    }

    /// Resolve registered native templates in this module's declaration records.
    pub fn native_declarations(&self) -> Result<Vec<NativeDeclaration>, DeclarationError> {
        let mut result = Vec::new();
        for function in &self.functions {
            if !matches!(function.implementation, CallableImplementation::Native(_)) {
                continue;
            }
            let id = self.definition(DefinitionKind::Function, &function.signature.name)?;
            result.push(self.native_declaration(id, function.clone()));
        }
        for contract in &self.traits {
            let owner = self.definition(DefinitionKind::Trait, &contract.name)?;
            for function in &contract.methods {
                if !matches!(function.implementation, CallableImplementation::Native(_)) {
                    continue;
                }
                let id = Self::method_id(&owner, &function.signature.name)?;
                let mut function = function.clone();
                function.signature.generic_params = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .chain(function.signature.generic_params)
                    .collect();
                function.signature.bounds = GenericBound::normalize(
                    contract
                        .bounds
                        .iter()
                        .chain(&function.signature.bounds)
                        .cloned(),
                    &CancellationToken::default(),
                )
                .map_err(|error| {
                    DeclarationError(format!("invalid Native trait bounds: {error:?}"))
                })?;
                result.push(self.native_declaration(id, function));
            }
        }
        for (index, implementation) in self.implementations.iter().enumerate() {
            let owner = self.implementation_id(index)?;
            for function in &implementation.methods {
                if !matches!(function.implementation, CallableImplementation::Native(_)) {
                    continue;
                }
                let id = Self::method_id(&owner, &function.signature.name)?;
                let mut function = function.clone();
                function.signature.bounds = GenericBound::normalize(
                    implementation
                        .bounds
                        .iter()
                        .chain(&function.signature.bounds)
                        .cloned(),
                    &CancellationToken::default(),
                )
                .map_err(|error| DeclarationError(format!("invalid native bounds: {error:?}")))?;
                result.push(self.native_declaration(id, function));
            }
        }
        Ok(result)
    }

    fn native_declaration(&self, id: DefinitionId, function: FnDecl) -> NativeDeclaration {
        NativeDeclaration {
            function,
            path_operation: self.path_operations.get(&id).cloned(),
            concrete_result: self.concrete_results.get(&id).cloned(),
            callable_requirements: self
                .callable_requirements
                .get(&id)
                .cloned()
                .unwrap_or_default(),
            declaration: id,
        }
    }

    /// Check supplied expression bodies in their callable's binder scope before
    /// lowering or rendering declaration identities as source names. Script declarations
    /// without a structured body may still have separately supplied source.
    pub fn validate_script_bodies(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DeclarationError> {
        if self.script_bodies.is_empty() {
            return Ok(());
        }
        let mut remaining: BTreeSet<_> = self.script_bodies.keys().collect();
        let mut check = |id,
                         function: &FnDecl,
                         inherited: &[GenericParam],
                         self_owner: Option<&DefinitionId>| {
            if let Some(body) = self.script_bodies.get(&id) {
                let params = inherited
                    .iter()
                    .chain(&function.signature.generic_params)
                    .map(|p| p.owner.authored().map(|owner| (owner.clone(), p.position)))
                    .collect::<Option<_>>()
                    .ok_or_else(|| {
                        DeclarationError("generated binder in Script declaration".into())
                    })?;
                body.validate_types(&params, self_owner, cancel)
                    .map_err(|error| {
                        DeclarationError(format!(
                            "invalid structured Script body for {}: {error}",
                            function.signature.name
                        ))
                    })?;
                remaining.remove(&id);
            }
            Ok::<_, DeclarationError>(())
        };
        for function in &self.functions {
            if function.implementation == CallableImplementation::Script {
                check(
                    self.definition(DefinitionKind::Function, &function.signature.name)?,
                    function,
                    &[],
                    None,
                )?;
            }
        }
        for contract in &self.traits {
            let owner = self.definition(DefinitionKind::Trait, &contract.name)?;
            for method in &contract.methods {
                if method.implementation == CallableImplementation::Script {
                    check(
                        Self::method_id(&owner, &method.signature.name)?,
                        method,
                        &contract.generic_params,
                        Some(&owner),
                    )?;
                }
            }
        }
        for (index, implementation) in self.implementations.iter().enumerate() {
            let owner = self.implementation_id(index)?;
            for method in &implementation.methods {
                if method.implementation == CallableImplementation::Script {
                    check(
                        Self::method_id(&owner, &method.signature.name)?,
                        method,
                        &[],
                        Some(&owner),
                    )?;
                }
            }
        }
        if !remaining.is_empty() {
            return Err(DeclarationError(
                "body does not belong to a Script declaration".into(),
            ));
        }
        Ok(())
    }

    /// Validate local declaration records and their references. The caller must
    /// separately validate external references against its admitted dependency closure.
    pub fn validate(
        &self,
        receiver_owner: &impl Fn(&Ty) -> Option<ModuleIdentity>,
    ) -> Result<(), DeclarationError> {
        let fail = || DeclarationError("invalid or unsupported native declaration".into());
        if self.dependencies.len() > 4096
            || self.dependencies.contains(&self.identity)
            || !self.declaration_count_valid()
        {
            return Err(fail());
        }
        let mut names = HashSet::new();
        let cancel = CancellationToken::default();
        self.validate_source_names(&cancel)?;
        let declared = self.declared_definitions(&cancel)?;
        self.visit_definition_ids(
            &mut |id| {
                if id.module() == &self.identity && !declared.contains(id) {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
                Ok(())
            },
            &cancel,
        )
        .map_err(|error| DeclarationError(format!("invalid native identities: {error}")))?;
        self.validate_script_bodies(&cancel)?;
        let mut paths = HashSet::new();
        for path in &self.paths {
            if !paths.insert(path)
                || path.root.module() != &self.identity
                || path.root.depth() != 1
                || path.root.kind() != Some(DefinitionKind::HostType)
                || path.root.occurrence() != Some(0)
                || !declared.contains(&path.root)
            {
                return Err(DeclarationError(
                    "manual paths must belong to an owned external root".into(),
                ));
            }
        }
        for ty in &self.types {
            for payload in ty
                .fields
                .iter()
                .map(|field| &field.ty)
                .chain(ty.variants.iter().flat_map(|variant| &variant.payload))
            {
                supported_type(payload)?;
            }
            if !names.insert((NameNamespace::Type, &ty.name))
                || !matches!(
                    ty.kind,
                    TypeDefKind::Struct
                        | TypeDefKind::Enum
                        | TypeDefKind::Native(_)
                        | TypeDefKind::NativeStorage(_)
                        | TypeDefKind::Host(_)
                )
            {
                return Err(fail());
            }
            let owner = self.definition(ty.kind.definition_kind(), &ty.name)?;
            if !type_definition_valid(ty, &owner, &cancel) {
                return Err(fail());
            }
        }
        for item in &self.traits {
            if !names.insert((NameNamespace::Type, &item.name))
                || item.associated_types.iter().any(|member| {
                    !member.generic_params.is_empty() || !member.parameter_bounds.is_empty()
                })
                || !item.associated_consts.is_empty()
                || item.methods.iter().any(|method| {
                    !matches!(
                        method.implementation,
                        CallableImplementation::Required
                            | CallableImplementation::Script
                            | CallableImplementation::Native(_)
                    )
                })
            {
                return Err(fail());
            }
            let owner = self.definition(DefinitionKind::Trait, &item.name)?;
            if !trait_valid(item, &owner, &cancel) {
                return Err(fail());
            }
        }
        for function in &self.functions {
            let owner = self.definition(DefinitionKind::Function, &function.signature.name)?;
            if !names.insert((NameNamespace::Value, &function.signature.name)) {
                return Err(fail());
            }
            if !(matches!(
                function.implementation,
                CallableImplementation::Native(_) | CallableImplementation::Script
            ) || (function.signature.generic_params.is_empty()
                && function.signature.bounds.is_empty()))
                || !function_valid(function, &owner, &Parameters::new(), None, &cancel)
            {
                return Err(fail());
            }
        }
        for owner in &self.variant_exports {
            let Some(ty) = self.types.iter().find(|ty| ty.name == *owner) else {
                return Err(fail());
            };
            if !matches!(ty.kind, TypeDefKind::Enum) {
                return Err(fail());
            }
            for variant in &ty.variants {
                if !names.insert((NameNamespace::Value, &variant.name)) {
                    return Err(fail());
                }
            }
        }
        if self.exports.len() > 4096 {
            return Err(fail());
        }
        for (name, target) in &self.exports {
            let segments = target.segments();
            if !names.insert((name.namespace, &name.name))
                || target.kind().and_then(NameNamespace::of_definition) != Some(name.namespace)
                || *target.module() == self.identity
                || !(1..=2).contains(&segments.len())
                || !matches!(
                    segments[0].kind,
                    DefinitionKind::Trait
                        | DefinitionKind::Struct
                        | DefinitionKind::Enum
                        | DefinitionKind::NativeType
                        | DefinitionKind::HostType
                )
                || segments
                    .iter()
                    .any(|part| !is_identifier(part.name) || part.occurrence != 0)
                || (segments.len() == 2
                    && (segments[0].kind != DefinitionKind::Enum
                        || segments[1].kind != DefinitionKind::Variant))
            {
                return Err(fail());
            }
        }
        if self.private_functions.len() > self.functions.len()
            || self.private_functions.iter().any(|id| {
                id.module() != &self.identity
                    || id.depth() != 1
                    || id.kind() != Some(DefinitionKind::Function)
                    || id.occurrence() != Some(0)
                    || !declared.contains(id)
            })
        {
            return Err(fail());
        }
        for (index, implementation) in self.implementations.iter().enumerate() {
            if implementation.trait_type.is_none()
                && !self.owns_inherent_receiver(&implementation.for_type, receiver_owner)
            {
                return Err(DeclarationError(
                    "inherent methods belong to the receiver's defining module".into(),
                ));
            }
            let owner = self.implementation_id(index)?;
            if implementation
                .generic_params
                .iter()
                .enumerate()
                .any(|(position, parameter)| {
                    parameter.owner.authored() != Some(&owner) || parameter.position != position
                })
            {
                return Err(fail());
            }
            let interface = implementation.trait_type.clone().map(Ty::interface);
            if !types_in_scope(
                [&implementation.for_type].into_iter().chain(&interface),
                &implementation.generic_params,
                &cancel,
            ) {
                return Err(DeclarationError(
                    "invalid scoped implementation header".into(),
                ));
            }
            let mut method_names = HashSet::new();
            if !native_bounds_valid(
                &implementation.bounds,
                &implementation.generic_params,
                &cancel,
            ) {
                return Err(fail());
            }
            for method in &implementation.methods {
                let method_id = Self::method_id(&owner, &method.signature.name)?;
                // Both source projection and structured HIR use the impl header
                // for an implicit receiver; never overwrite a different signature.
                if method
                    .signature
                    .params
                    .iter()
                    .enumerate()
                    .any(|(index, param)| {
                        param.name == "self" && (index != 0 || param.ty != implementation.for_type)
                    })
                {
                    return Err(DeclarationError(
                        "invalid implementation receiver parameter".into(),
                    ));
                }
                if self.path_operations.get(&method_id).is_some_and(|op| {
                        implementation.trait_type.is_some()
                            || !matches!((implementation.for_type).kind(), TyKind::Host(root) if root == &op.path.root)
                            || !implementation.generic_params.is_empty()
                    })
                    || !matches!(
                        method.implementation,
                        CallableImplementation::Native(_) | CallableImplementation::Script
                    )
                    || (method.implementation == CallableImplementation::Script
                        && method.host_policy.is_some())
                    || !method_names.insert(&method.signature.name)
                    || !method.signature
                        .generic_params
                        .starts_with(&implementation.generic_params)
                    || method.signature.generic_params[implementation.generic_params.len()..]
                        .iter()
                        .enumerate()
                        .any(|(position, parameter)| {
                            parameter.owner.authored() != Some(&method_id) || parameter.position != position
                        })
                    || !native_bounds_valid(&method.signature.bounds, &method.signature.generic_params, &cancel)
                {
                    return Err(fail());
                }
            }
        }
        let declarations = self.native_declarations()?;
        for required in declarations
            .iter()
            .flat_map(|declaration| &declaration.callable_requirements)
        {
            if required.interface.declaration.module() == &self.identity
                && !self.traits.iter().any(|contract| {
                    self.definition(DefinitionKind::Trait, &contract.name)
                        .as_ref()
                        == Ok(&required.interface.declaration)
                        && contract.methods.iter().any(|method| {
                            Self::method_id(&required.interface.declaration, &method.signature.name)
                                .as_ref()
                                == Ok(&required.member)
                                && method.signature.generic_params.len() == required.arguments.len()
                        })
                })
            {
                return Err(fail());
            }
        }
        if self.path_operations.iter().any(|(id, op)| {
            !paths.contains(&op.path) || !declarations.iter().any(|decl| decl.declaration == *id)
        }) || self.callable_requirements.len() > 4096
            || self.concrete_results.len() > 4096
            || self
                .concrete_results
                .keys()
                .any(|id| !declarations.iter().any(|decl| &decl.declaration == id))
            || self
                .callable_requirements
                .keys()
                .any(|id| !declarations.iter().any(|decl| &decl.declaration == id))
        {
            return Err(fail());
        }
        if declarations.iter().any(|item| {
            !matches!(
                item.function.implementation,
                CallableImplementation::Native(_)
            )
        }) {
            return Err(fail());
        }
        validate_native_declarations(&declarations, &self.identity, &cancel)
            .map_err(|error| DeclarationError(format!("invalid native declarations: {error:?}")))?;
        self.validate_implementations()?;
        self.validate_supported_types()?;
        Ok(())
    }

    fn validate_supported_types(&self) -> Result<(), DeclarationError> {
        for bound in self
            .types
            .iter()
            .flat_map(|ty| &ty.bounds)
            .chain(self.traits.iter().flat_map(|contract| &contract.bounds))
        {
            supported_type(&bound.ty)?;
            for constraint in &bound.constraints {
                supported_constraint(constraint)?;
            }
        }
        let mut functions = self.functions.iter().collect::<Vec<_>>();
        for contract in &self.traits {
            functions.extend(&contract.methods);
            for parent in &contract.supertraits {
                supported_type(&Ty::interface(parent.clone()))?;
            }
            for member in &contract.associated_types {
                for bound in &member.bounds {
                    supported_constraint(bound)?;
                }
            }
        }
        for implementation in &self.implementations {
            functions.extend(&implementation.methods);
            supported_type(&implementation.for_type)?;
            if let Some(trait_type) = &implementation.trait_type {
                supported_type(&Ty::interface(trait_type.clone()))?;
            }
            for bound in &implementation.bounds {
                supported_type(&bound.ty)?;
                for constraint in &bound.constraints {
                    supported_constraint(constraint)?;
                }
            }
        }
        for function in functions {
            supported_type(&function.signature.return_type)?;
            for parameter in &function.signature.params {
                supported_type(&parameter.ty)?;
            }
            for bound in &function.signature.bounds {
                supported_type(&bound.ty)?;
                for constraint in &bound.constraints {
                    supported_constraint(constraint)?;
                }
            }
        }
        Ok(())
    }
}

// Keep runtime registration independent of declaration text and source analysis.
fn supported_type(ty: &Ty) -> Result<(), DeclarationError> {
    let invalid = || DeclarationError("unsupported type in initial native API".into());
    if !ty.within_wire_limits() {
        return Err(invalid());
    }
    let named = |id: &DefinitionId| id.name().is_some_and(is_identifier);
    let nominal_valid = |id, kind| nominal_identity_valid(id, kind) && named(id);
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => return Err(invalid()),
            TyKind::Builtin(_) | TyKind::Parameter(_) | TyKind::SelfType(_) => {}
            TyKind::Host(id) => {
                if !nominal_valid(id, DefinitionKind::HostType) {
                    return Err(invalid());
                }
            }
            TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

            TyKind::Tuple(items) => {
                pending.extend(items);
            }
            TyKind::Function { params, result } => {
                for parameter in params {
                    supported_type(parameter)?;
                }
                pending.push(result);
            }
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                if !arguments.is_empty() || !named(member) {
                    return Err(invalid());
                }
                pending.push(receiver);
                supported_type(&Ty::interface(*interface.clone()))?;
            }
            TyKind::Trait(nominal) => {
                if !nominal_valid(&nominal.declaration, DefinitionKind::Trait)
                    || nominal.associated_types.keys().any(|id| !named(id))
                {
                    return Err(invalid());
                }
                pending.extend(&nominal.arguments);
                pending.extend(nominal.associated_types.values());
            }
            TyKind::Struct(nominal) | TyKind::NativeObject(nominal) | TyKind::Enum(nominal) => {
                let kind = match ty.kind() {
                    TyKind::Struct(_) => DefinitionKind::Struct,
                    TyKind::NativeObject(_) => DefinitionKind::NativeType,
                    _ => DefinitionKind::Enum,
                };
                if !nominal_valid(&nominal.declaration, kind)
                    || !nominal.associated_types.is_empty()
                {
                    return Err(invalid());
                }
                pending.extend(&nominal.arguments);
            }
        }
    }
    Ok(())
}

fn supported_constraint(constraint: &NominalTy) -> Result<(), DeclarationError> {
    supported_type(&Ty::interface(constraint.clone()))
}

mod identity;
mod implementation;
mod input;
mod references;
mod source_names;
