//! Retain referenced contracts, not arbitrary authority from an authoring view.
use crate::{
    error::RuntimeError,
    native::catalog::{DeclarationCatalog, ownership::insert_contract},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId, references::DefinitionReferences},
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TypeDef, TypeDefKind, callable::CallableImplementation,
        module::ModuleDecl, path::HostPathSegmentDeclaration,
    },
    decode_limits::MAX_NESTED_RECORDS,
};
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    scalar::BuiltinType,
    ty::{
        GenericBound, NominalTy, Ty, TyKind,
        matching::{ImplementationPattern, match_header, match_pattern},
    },
};

use std::{collections::BTreeSet, iter, sync::Arc};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Reference {
    Type(DefinitionId),
    External(DefinitionId),
    Enum(NominalTy),
    Trait(DefinitionId),
    Template(DefinitionId),
    Obligation(Ty, NominalTy),
    Implementation(DefinitionId),
    SourceImpl(DefinitionId),
    Constructor(NativeTypeConstructor),
}

#[derive(Default)]
struct References {
    pending: Vec<Reference>,
}

/// A transitive closure over one explicitly scoped catalog. Extending it keeps
/// exact binding requirements while reusing already visited module references.
#[derive(Clone)]
pub(crate) struct DependencyClosure {
    pub(crate) catalog: DeclarationCatalog,
    seen: BTreeSet<Reference>,
}

impl References {
    fn nominal(&mut self, nominal: &NominalTy) -> Result<(), RuntimeError> {
        self.pending
            .push(Reference::Trait(nominal.declaration.clone()));
        for ty in nominal
            .arguments
            .iter()
            .chain(nominal.associated_types.values())
        {
            self.ty(ty)?;
        }
        Ok(())
    }

    fn ty(&mut self, ty: &Ty) -> Result<(), RuntimeError> {
        if !ty.within_wire_limits() {
            return Err(RuntimeError::metadata_conflict(
                "oversized native dependency type",
            ));
        }
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            match ty.kind() {
                TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                    return Err(RuntimeError::metadata_conflict(
                        "unresolved native dependency type",
                    ));
                }
                TyKind::Host(id) => self.pending.push(Reference::External(id.clone())),
                TyKind::NativeObject(nominal)
                | TyKind::Trait(nominal)
                | TyKind::Struct(nominal)
                | TyKind::Enum(nominal) => {
                    if matches!((ty).kind(), TyKind::NativeObject(_) | TyKind::Struct(_)) {
                        self.pending
                            .push(Reference::Type(nominal.declaration.clone()));
                    }
                    if matches!((ty).kind(), TyKind::Enum(_)) {
                        self.pending.push(Reference::Enum(nominal.clone()));
                    }
                    if matches!((ty).kind(), TyKind::Trait(_)) {
                        self.pending
                            .push(Reference::Trait(nominal.declaration.clone()));
                    }
                    pending.extend(&nominal.arguments);
                    pending.extend(nominal.associated_types.values());
                }
                TyKind::Projection {
                    receiver,
                    interface,
                    arguments,
                    ..
                } => {
                    self.pending
                        .push(Reference::Trait(interface.declaration.clone()));
                    pending.push(receiver);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                    pending.extend(arguments);
                }
                TyKind::Array(item) => pending.push(item),
                TyKind::Range(item, kind) => {
                    self.pending
                        .push(Reference::Constructor(NativeTypeConstructor::Range(*kind)));
                    pending.push(item);
                }

                TyKind::Tuple(items) => pending.extend(items),
                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                TyKind::Builtin(BuiltinType::String) => self
                    .pending
                    .push(Reference::Constructor(NativeTypeConstructor::String)),
                TyKind::Builtin(_) | TyKind::Parameter(_) | TyKind::SelfType(_) => {}
            }
        }
        Ok(())
    }

    fn constraints(&mut self, constraints: &[NominalTy]) -> Result<(), RuntimeError> {
        for interface in constraints {
            self.nominal(interface)?;
        }
        Ok(())
    }

    fn bounds(&mut self, bounds: &[GenericBound]) -> Result<(), RuntimeError> {
        for bound in bounds {
            self.ty(&bound.ty)?;
            self.constraints(&bound.constraints)?;
            for interface in &bound.constraints {
                self.pending
                    .push(Reference::Obligation(bound.ty.clone(), interface.clone()));
            }
        }
        Ok(())
    }

    fn function(&mut self, function: &FnDecl) -> Result<(), RuntimeError> {
        self.bounds(&function.signature.bounds)?;
        for ty in function
            .signature
            .params
            .iter()
            .map(|param| &param.ty)
            .chain(iter::once(&function.signature.return_type))
        {
            self.ty(ty)?;
        }
        Ok(())
    }

    fn declaration(&mut self, declaration: &NativeDeclaration) -> Result<(), RuntimeError> {
        self.function(&declaration.function)?;
        if let Some(receiver) = &declaration.concrete_result {
            self.ty(receiver)?;
            if let TyKind::Trait(interface) = declaration.function.signature.return_type.kind() {
                self.pending
                    .push(Reference::Obligation(receiver.clone(), interface.clone()));
            }
        }
        for requirement in &declaration.callable_requirements {
            self.ty(&requirement.receiver)?;
            self.nominal(&requirement.interface)?;
            // A callback on a constructed receiver can use an ordinary impl
            // without an identical explicit function bound. Retain that impl
            // and its transitive bindings for source-free contract validation.
            self.pending.push(Reference::Obligation(
                requirement.receiver.clone(),
                requirement.interface.clone(),
            ));
            for argument in &requirement.arguments {
                self.ty(argument)?;
            }
        }
        Ok(())
    }

    fn type_definition(&mut self, declaration: &TypeDef) -> Result<(), RuntimeError> {
        self.bounds(&declaration.bounds)?;
        for ty in declaration.fields.iter().map(|field| &field.ty).chain(
            declaration
                .variants
                .iter()
                .flat_map(|variant| &variant.payload),
        ) {
            self.ty(ty)?;
        }
        Ok(())
    }
}

impl DeclarationCatalog {
    pub(crate) fn dependency_closure<'a>(
        &self,
        traits: impl IntoIterator<Item = DefinitionId>,
        declarations: impl IntoIterator<Item = &'a NativeDeclaration>,
        modules: impl IntoIterator<Item = &'a ModuleDecl>,
    ) -> Result<DependencyClosure, RuntimeError> {
        let mut references = References::default();
        references
            .pending
            .extend(traits.into_iter().map(Reference::Trait));
        for declaration in declarations {
            references.declaration(declaration)?;
        }
        let catalog = Self::default();
        for module in modules {
            references.pending.extend(
                module
                    .paths
                    .iter()
                    .map(|path| Reference::External(path.root.clone())),
            );
            for ty in &module.types {
                references.type_definition(ty)?;
            }
            for implementation in &module.implementations {
                if let Some(interface) = &implementation.trait_type {
                    references.nominal(interface)?;
                }
                references.ty(&implementation.for_type)?;
                references.bounds(&implementation.bounds)?;
            }
        }
        self.resolve_dependencies(
            references,
            DependencyClosure {
                catalog,
                seen: BTreeSet::new(),
            },
        )
    }

    /// A source method carries its checked owner header as well as its signature.
    pub(crate) fn source_binding_dependencies(
        &self,
        declaration: &NativeDeclaration,
        trait_owner: Option<DefinitionId>,
        implementation: Option<DefinitionId>,
    ) -> Result<Self, RuntimeError> {
        let mut references = References::default();
        references.declaration(declaration)?;
        references.pending.extend(trait_owner.map(Reference::Trait));
        references
            .pending
            .extend(implementation.map(Reference::Implementation));
        Ok(self
            .resolve_dependencies(
                references,
                DependencyClosure {
                    catalog: Self::default(),
                    seen: BTreeSet::new(),
                },
            )?
            .catalog)
    }

    /// Module-wide obligations include re-exports and Script signatures/bodies even when no
    /// Rust entry mentions them. Keep these out of another binding's individual proof closure.
    pub(crate) fn module_dependencies<'a>(
        &self,
        base: &DependencyClosure,
        module: &ModuleDecl,
        required_traits: &mut BTreeSet<DefinitionId>,
        declarations: impl IntoIterator<Item = &'a NativeDeclaration>,
    ) -> Result<Self, RuntimeError> {
        if self.authored.is_empty() && self.authored_types.is_empty() && required_traits.is_empty()
        {
            return self.binding_dependencies(base, declarations);
        }
        let mut seed = base.clone();
        for owner in &module.dependencies {
            if let Some(origin) = self.authored_origin(owner) {
                Arc::make_mut(&mut seed.catalog.authored).insert(owner.clone(), origin);
            }
        }
        let mut references = References::default();
        for path in required_traits.iter() {
            if !self.is_source_requirement(path, &module.identity) {
                return Err(RuntimeError::metadata_conflict(
                    "missing verified public source trait requirement",
                ));
            }
            references.pending.push(Reference::Trait(path.clone()));
        }
        let mut used_traits = BTreeSet::new();
        module
            .visit_definition_ids(
                &mut |id| {
                    // Members, variants and generic binders are covered by their declaring nominal.
                    let authored_owner = self.authored.contains_key(id.module());
                    let mut current = Some(id);
                    while let Some(id) = current {
                        if (authored_owner && self.types.contains_key(id))
                            || self.authored_types.contains_key(id)
                        {
                            references.pending.push(Reference::Type(id.clone()));
                            break;
                        }
                        if authored_owner && self.traits.contains_key(id) {
                            used_traits.insert(id.clone());
                            references.pending.push(Reference::Trait(id.clone()));
                            break;
                        }
                        current = id.parent();
                    }
                    Ok(())
                },
                &CancellationToken::default(),
            )
            .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))?;
        // Direct uses owe a portable record. The transitive proof closure and unrelated
        // siblings in the verified owner are not additional importer references.
        for id in used_traits {
            if self.is_source_requirement(&id, &module.identity) {
                required_traits.insert(id);
            }
        }
        if required_traits.len() > MAX_NESTED_RECORDS {
            return Err(RuntimeError::metadata_conflict(
                "too many source trait requirements",
            ));
        }
        for declaration in declarations {
            references.declaration(declaration)?;
        }
        Ok(self.resolve_dependencies(references, seed)?.catalog)
    }

    pub(crate) fn binding_dependencies<'a>(
        &self,
        base: &DependencyClosure,
        declarations: impl IntoIterator<Item = &'a NativeDeclaration>,
    ) -> Result<Self, RuntimeError> {
        let mut references = References::default();
        for declaration in declarations {
            references.declaration(declaration)?;
        }
        Ok(self.resolve_dependencies(references, base.clone())?.catalog)
    }

    fn resolve_dependencies(
        &self,
        mut references: References,
        mut closure: DependencyClosure,
    ) -> Result<DependencyClosure, RuntimeError> {
        let mut bound_applications = 0;
        while let Some(reference) = references.pending.pop() {
            if !closure.seen.insert(reference.clone()) {
                continue;
            }
            match reference {
                Reference::External(id) => {
                    if !self
                        .types
                        .get(&id)
                        .is_some_and(|declaration| matches!(declaration.kind, TypeDefKind::Host(_)))
                    {
                        return Err(RuntimeError::metadata_conflict(
                            "external type is absent from the declaration catalog",
                        ));
                    }
                    references.pending.push(Reference::Type(id.clone()));
                    if let Some(paths) = self.paths.get(&id) {
                        insert_contract(
                            &mut closure.catalog.paths,
                            id,
                            paths.clone(),
                            "conflicting external path requirements",
                        )?;
                        for path in paths {
                            for segment in &path.segments {
                                match segment {
                                    HostPathSegmentDeclaration::Field(_) => {}
                                    HostPathSegmentDeclaration::Index(index) => {
                                        for ty in [&index.collection, &index.index, &index.result] {
                                            references.ty(ty)?;
                                        }
                                    }
                                    HostPathSegmentDeclaration::Virtual(step) => {
                                        references.ty(&step.result)?
                                    }
                                }
                            }
                        }
                    }
                }
                Reference::Enum(applied) => {
                    let declaration = self.types.get(&applied.declaration).ok_or_else(|| {
                        RuntimeError::metadata_conflict(
                            "enum is absent from the declaration catalog",
                        )
                    })?;
                    if declaration.kind != TypeDefKind::Enum
                        || declaration.generic_params.len() != applied.arguments.len()
                        || !applied.associated_types.is_empty()
                    {
                        return Err(RuntimeError::metadata_conflict(
                            "invalid registered enum application",
                        ));
                    }
                    references
                        .pending
                        .push(Reference::Type(applied.declaration));
                }
                Reference::Constructor(constructor) => {
                    let path = constructor.declaration();
                    if self.authored_type_origin(&path).is_some() {
                        references.pending.push(Reference::Type(path));
                    }
                }
                Reference::Obligation(receiver, interface) => {
                    let cancel = CancellationToken::default();
                    let invalid =
                        |_| RuntimeError::metadata_conflict("invalid implementation dependency");
                    let native = self.implementations.iter().filter_map(|(id, imp)| {
                        Some((
                            Reference::Implementation(id.clone()),
                            ImplementationPattern {
                                parameters: &imp.generic_params,
                                receiver: &imp.for_type,
                                interface: imp.trait_type.as_ref()?,
                            },
                        ))
                    });
                    for (reference, pattern) in native {
                        if match_pattern(pattern, &interface, &receiver, &cancel)
                            .map_err(invalid)?
                            .is_some()
                        {
                            references.pending.push(reference);
                        }
                    }
                    for (id, imp) in self.source_impls.iter() {
                        let TyKind::Trait(implemented) = imp.trait_type.kind() else {
                            unreachable!("verified interface")
                        };
                        let pattern = ImplementationPattern {
                            parameters: &imp.generic_params,
                            receiver: &imp.for_type,
                            interface: implemented,
                        };
                        if let Some(substitution) =
                            match_header(pattern, &interface, &receiver, &cancel)
                                .map_err(invalid)?
                        {
                            // The linked proof checks associated outputs and applicability. Retain the
                            // instantiated prerequisites too (e.g. Into<D> needs D: From<S>).
                            if !imp.bounds.is_empty() {
                                bound_applications += 1;
                                if bound_applications > 4096 {
                                    return Err(RuntimeError::metadata_conflict(
                                        "authored implementation dependencies exceed proof limits",
                                    ));
                                }
                                references.bounds(
                                    &substitution
                                        .apply_bounds(&imp.bounds, &cancel)
                                        .map_err(invalid)?,
                                )?;
                            }
                            references.pending.push(Reference::SourceImpl(id.clone()));
                        }
                    }
                }
                Reference::SourceImpl(id) => {
                    let table = self
                        .source_impls
                        .get(&id)
                        .expect("matched authored implementation");
                    references.bounds(&table.bounds)?;
                    references.ty(&table.trait_type)?;
                    references.ty(&table.for_type)?;
                    for family in &table.associated_type_families {
                        references.bounds(&family.bounds)?;
                        references.ty(&family.value)?;
                    }
                    for constant in &table.associated_consts {
                        references.ty(&constant.ty)?;
                    }
                    for method in &table.methods {
                        references.function(method)?;
                    }
                    closure.catalog.retain_authored_origin(self, &id);
                    insert_contract(
                        &mut closure.catalog.source_impls,
                        id,
                        table.clone(),
                        "conflicting authored implementation requirements",
                    )?;
                }
                Reference::Implementation(id) => {
                    let implementation = self.implementations.get(&id).ok_or_else(|| {
                        RuntimeError::metadata_conflict("missing native implementation dependency")
                    })?;
                    references.bounds(&implementation.bounds)?;
                    references.ty(&implementation.for_type)?;
                    if let Some(interface) = &implementation.trait_type {
                        references.nominal(interface)?;
                    }
                    for method in &implementation.methods {
                        if !matches!(method.implementation, CallableImplementation::Native(_)) {
                            references.function(method)?;
                            continue;
                        }
                        references.pending.push(Reference::Template(
                            id.child(DefinitionKind::Method, &method.signature.name, 0)
                                .map_err(|error| {
                                    RuntimeError::metadata_conflict(error.to_string())
                                })?,
                        ));
                    }
                    closure.catalog.insert_implementation(id, implementation)?;
                }
                Reference::Type(id) => {
                    closure.catalog.retain_authored_type_origin(self, &id);
                    let declaration = self.types.get(&id).ok_or_else(|| {
                        RuntimeError::metadata_conflict(
                            "native storage type is absent from the declaration catalog",
                        )
                    })?;
                    references.type_definition(declaration)?;
                    insert_contract(
                        &mut closure.catalog.types,
                        id,
                        declaration.clone(),
                        "conflicting native storage type contracts",
                    )?;
                }
                Reference::Trait(id) => {
                    closure.catalog.retain_authored_origin(self, &id);
                    let contract = self.traits.get(&id).ok_or_else(|| {
                        RuntimeError::metadata_conflict(
                            "native trait dependency is absent from the catalog",
                        )
                    })?;
                    references.bounds(&contract.bounds)?;
                    for parent in &contract.supertraits {
                        references.nominal(parent)?;
                    }
                    for member in &contract.associated_types {
                        references.bounds(&member.parameter_bounds)?;
                        references.constraints(&member.bounds)?;
                    }
                    for member in &contract.associated_consts {
                        references.ty(&member.ty)?;
                    }
                    for method in &contract.methods {
                        references.function(method)?;
                    }
                    insert_contract(
                        &mut closure.catalog.traits,
                        id,
                        contract.clone(),
                        "conflicting native trait contracts",
                    )?;
                }
                Reference::Template(id) => {
                    let declaration = self.declarations.get(&id).ok_or_else(|| {
                        RuntimeError::metadata_conflict(
                            "native default template dependency is absent from the catalog",
                        )
                    })?;
                    references.declaration(declaration)?;
                    closure.catalog.insert_declaration(declaration.clone())?;
                }
            }
        }
        Ok(closure)
    }
}

#[cfg(test)]
mod tests {
    use super::DeclarationCatalog;
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_exec::declarations::{
        FieldDef, FnDecl, TypeDef, TypeDefKind,
        callable::{CallableImplementation, MethodPolicy},
        host::{
            HostCallPolicy, HostFieldPolicy, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        module::ModuleDecl,
    };
    use kagari_types::{
        declaration::{FnSignatureCore, Param},
        scalar::BuiltinType,
        ty::Ty,
        visibility::Visibility,
    };
    use std::slice;

    #[test]
    fn external_dependencies_close_recursive_schemas_and_reject_dto_identities() {
        let mut module = ModuleDecl::new(ModuleIdentity::new("example", ["roots"]).unwrap());
        let root_kind = TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
            path_access: PathAccess::ReadOnly,
        });
        for (name, kind) in [
            ("Player", root_kind),
            ("Stats", root_kind),
            ("Dto", TypeDefKind::Struct),
        ] {
            module.types.push(TypeDef {
                name: name.into(),
                kind,
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            });
        }

        let id = |name| module.definition(DefinitionKind::HostType, name).unwrap();
        let player = id("Player");
        let stats = id("Stats");
        let root = DefinitionId::root(module.identity.clone()).unwrap();
        let entry = root.child(DefinitionKind::Function, "identity", 0).unwrap();
        for (name, ty, visibility) in [
            ("parent", Ty::host(player.clone()), Visibility::Private),
            ("stats", Ty::host(stats), Visibility::Public),
        ] {
            module.types[0].fields.push(FieldDef {
                name: name.into(),
                ty,
                visibility,
                mutable: false,
                host_policy: Some(HostFieldPolicy {
                    readable: true,
                    path_access: PathAccess::ReadOnly,
                }),
            });
        }
        module.functions.push(FnDecl {
            implementation: CallableImplementation::Native(entry),
            host_policy: Some(HostCallPolicy {
                passing: vec![HostPassingStyle::Owned],
                effects: Default::default(),
            }),
            method_policy: MethodPolicy::default(),
            signature: FnSignatureCore {
                name: "identity".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![Param {
                    name: "player".into(),
                    ty: Ty::host(player),
                    mutable: false,
                }],
                return_type: Ty::builtin(BuiltinType::Unit),
            },
        });

        let metadata = module;
        let catalog = DeclarationCatalog::from_declarations([&metadata]).unwrap();
        let declaration = catalog.declarations.values().next().unwrap();
        let closure = catalog.dependency_closure([], [declaration], []).unwrap();
        for name in ["Player", "Stats"] {
            let id = catalog.named_type(&metadata.identity, name).unwrap().id();
            let schema = catalog.types.get(&id).unwrap();
            assert_eq!(catalog.checked_export_owner(&id).unwrap(), id);
            assert_eq!(closure.catalog.types.get(&id), Some(schema));
        }
        assert!(
            closure
                .catalog
                .types
                .values()
                .all(|schema| schema.name != "Dto")
        );
        let (dto, _) = catalog
            .types
            .iter()
            .find(|(_, schema)| schema.name == "Dto")
            .unwrap();
        let mut forged = declaration.clone();
        forged.function.signature.params[0].ty = Ty::host(dto.clone());
        let empty = catalog.dependency_closure([], [], []).unwrap();
        assert!(
            catalog
                .binding_dependencies(&empty, slice::from_ref(&forged))
                .is_err()
        );
    }
}
