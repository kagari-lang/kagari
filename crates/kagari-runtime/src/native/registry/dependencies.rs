//! Match required registration authority against the verified executable closure.
use crate::{
    error::RuntimeError,
    module::VerifiedProgram,
    native::{catalog::DeclarationCatalog, registry::matching},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::module::BytecodeModule;
use kagari_exec::{
    declarations::{
        TraitDef, TypeDefKind,
        module::ImplDecl,
        schema::{comparison_trait_shape_valid, future_shape_valid, operation_trait_shape_valid},
    },
    exec_types::{
        InterfaceTable, PublicItem, inherent::InherentTable, named::NamedContract, trait_contract,
        type_contract,
    },
};
use kagari_types::{
    language::{
        Protocol,
        binding::future_declaration,
        constructors::NativeTypeConstructor,
        conversion::is_library_forwarding_trait,
        requirements,
        schema::{CoreEnum, constructor_shape_valid},
    },
    range::RangeKind,
    ty::TyKind,
};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Only follow the requesting module's verified edges. A layout in that module,
/// or a declaration in another branch of the program, is not an imported owner.
pub(super) fn reachable_owner<'a>(
    module: &BytecodeModule,
    owner: &ModuleIdentity,
    program: &'a VerifiedProgram,
) -> Option<&'a BytecodeModule> {
    let mut seen = HashSet::new();
    let mut pending = module.dependencies.clone();
    while let Some(next) = pending.pop() {
        if seen.insert(next) {
            let dependency = &program.modules()[next.index()];
            if &dependency.identity == owner {
                return Some(dependency);
            }
            pending.extend_from_slice(&dependency.dependencies);
        }
    }
    None
}

fn public_enum_valid(required: CoreEnum, module: &BytecodeModule) -> bool {
    let id = required.declaration();
    type_contract(&module.identity, &module.public_items, &id)
        .is_some_and(|record| required.shape_valid(&id, record.shape()))
}

/// Registered value/external schemas and checked source storage remain exact
/// even without callable imports.
pub(super) fn validate_installed_values(
    installed: &DeclarationCatalog,
    checked_source: Option<&DeclarationCatalog>,
    module: &BytecodeModule,
    program: &VerifiedProgram,
) -> Result<(), RuntimeError> {
    let future = future_declaration();
    if &module.identity == future.module()
        && !type_contract(&module.identity, &module.public_items, &future)
            .is_some_and(|ty| future_shape_valid(&future, ty))
    {
        return Err(RuntimeError::module_validation(
            "missing or invalid public core Future declaration",
        ));
    }
    if module.identity == Protocol::PartialOrd.module()
        && reachable_owner(module, CoreEnum::Option.declaration().module(), program).is_none()
    {
        return Err(RuntimeError::module_validation(
            "comparison requires the reachable public Option declaration",
        ));
    }
    // Every reached owner is checked on its own module, including Option when
    // loaded without cmp.
    let authored = !installed.contains_module(&module.identity);
    if authored {
        if module.identity == Protocol::From.module() {
            let required = CoreEnum::Result;
            let name = required.declaration();
            let owner = reachable_owner(module, name.module(), program).ok_or_else(|| {
                RuntimeError::module_validation(format!(
                    "{} requires the reachable {required:?} owner",
                    module.identity
                ))
            })?;
            // An installed owner may legitimately be partial. When another module
            // uses the source operation, its signature still needs this public type.
            if installed.contains_module(&owner.identity)
                && (!installed.types.contains_key(&name) || !public_enum_valid(required, owner))
            {
                return Err(RuntimeError::module_validation(format!(
                    "installed dependency lacks the required public {required:?} schema"
                )));
            }
        }
        if module.identity == Protocol::Try.module() {
            for kind in RangeKind::ALL {
                validate_constructor(NativeTypeConstructor::Range(kind), module)?;
            }
        } else if &module.identity == NativeTypeConstructor::String.declaration().module() {
            validate_constructor(NativeTypeConstructor::String, module)?;
        }
    }
    for required in CoreEnum::COMPARISON
        .into_iter()
        .chain(CoreEnum::OPERATIONS.into_iter().filter(|_| authored))
    {
        let name = required.declaration();
        if name.module() != &module.identity {
            continue;
        }
        if installed.contains_module(name.module()) && !installed.types.contains_key(&name) {
            return Err(RuntimeError::module_validation(format!(
                "installed owner lacks the required comparison enum in {}",
                name.module()
            )));
        }
        if !public_enum_valid(required, module) {
            return Err(RuntimeError::module_validation(format!(
                "missing or invalid public {} enum {required:?} in {}",
                if CoreEnum::COMPARISON.contains(&required) {
                    "comparison"
                } else {
                    "operation"
                },
                module.identity
            )));
        }
    }
    for (id, expected) in installed.types.iter() {
        let source_storage = matches!(expected.kind, TypeDefKind::NativeStorage(_))
            && checked_source.is_some_and(|catalog| catalog.types.get(id).is_some());
        if !source_storage
            && !matches!(
                expected.kind,
                TypeDefKind::Struct | TypeDefKind::Enum | TypeDefKind::Host(_)
            )
        {
            continue;
        }
        if id.module() != &module.identity {
            continue;
        }
        let actual = type_contract(&module.identity, &module.public_items, id).or_else(|| {
            source_storage
                .then(|| {
                    module.private_types.iter().find_map(|record| {
                        (record.declaration == *id).then_some(&record.definition)
                    })
                })
                .flatten()
        });
        if actual != Some(expected) {
            return Err(RuntimeError::module_validation(if source_storage {
                "checked source Native storage differs from its installed contract"
            } else {
                "registered value schema differs from its installed contract"
            }));
        }
    }
    for required in &module.external_types {
        if installed.types.get(&required.declaration) != Some(&required.definition) {
            return Err(RuntimeError::module_validation(
                "external type dependency lacks its exact installed contract",
            ));
        }
    }
    Ok(())
}

fn validate_constructor(
    constructor: NativeTypeConstructor,
    module: &BytecodeModule,
) -> Result<(), RuntimeError> {
    let path = constructor.declaration();
    if !type_contract(&module.identity, &module.public_items, &path)
        .is_some_and(|record| constructor_shape_valid(&path, record.shape()))
    {
        return Err(RuntimeError::module_validation(format!(
            "missing or invalid public language constructor: {constructor:?}"
        )));
    }
    Ok(())
}

/// Installed trait identities retain their exact contracts even without calls.
/// Without an installed owner, supported public core traits must prove their operation
/// contracts. This never authorizes a native function or storage provider.
pub(super) fn validate_installed_traits(
    installed: &DeclarationCatalog,
    pins: &BTreeMap<DefinitionId, TraitDef>,
    module: &BytecodeModule,
) -> Result<(), RuntimeError> {
    let authored = !installed.contains_module(&module.identity);
    let mut companions = if authored {
        requirements::companions(&module.identity).to_vec()
    } else {
        vec![]
    };
    let mut missing: Vec<_> = Protocol::ALL
        .into_iter()
        .filter(|protocol| protocol.module() == module.identity)
        .collect();
    for item in &module.public_items {
        let PublicItem::Trait(contract) = item else {
            continue;
        };

        let id = DefinitionId::root(module.identity.clone())
            .and_then(|root| root.child(DefinitionKind::Trait, &contract.name, 0))
            .map_err(|error| RuntimeError::module_validation(error.to_string()))?;
        let role = missing
            .iter()
            .position(|protocol| protocol.name() == contract.name);
        let comparison_role = role.is_some_and(|index| missing[index].comparison());
        if comparison_role && !comparison_trait_shape_valid(&id, contract) {
            return Err(RuntimeError::module_validation(format!(
                "invalid public comparison trait: {}",
                contract.name
            )));
        }
        let companion = companions.iter().position(|name| *name == contract.name);
        let operation = authored
            && (role.is_some_and(|i| missing[i].source_operation()) || companion.is_some());
        if operation && !operation_trait_shape_valid(&id, contract) {
            return Err(RuntimeError::module_validation(format!(
                "invalid public operation trait: {}",
                contract.name
            )));
        }
        let valid = if let Some(expected) = installed.traits.get(&id).or_else(|| pins.get(&id)) {
            matching::trait_contract(&id, expected, contract)
        } else if role.is_some() || companion.is_some() {
            operation || (authored && comparison_role)
        } else {
            contract.conversion_adapter.is_none() && !is_library_forwarding_trait(&id)
        };
        if !valid {
            return Err(RuntimeError::module_validation(format!(
                "reserved or native trait differs from its installed contract: {}",
                contract.name
            )));
        }
        if let Some(index) = companion {
            companions.swap_remove(index);
        }
        if let Some(index) = role {
            missing.swap_remove(index);
        }
    }
    for contract in &module.trait_contracts {
        let id = &contract.declaration;
        if pins.get(id).is_some() {
            return Err(RuntimeError::module_validation(format!(
                "pinned source trait must be public: {}",
                contract.abi.name
            )));
        }
        let valid = if let Some(expected) = installed.traits.get(id) {
            matching::trait_contract(id, expected, &contract.abi)
        } else {
            Protocol::from_definition(id).is_none()
                && !is_library_forwarding_trait(id)
                && contract.abi.conversion_adapter.is_none()
                && !(authored
                    && requirements::companions(&module.identity)
                        .contains(&contract.abi.name.as_str())
                    && id.module() == &module.identity
                    && id.depth() == 1
                    && id.kind() == Some(DefinitionKind::Trait)
                    && id.occurrence() == Some(0)
                    && id.name() == Some(contract.abi.name.as_str()))
        };
        if !valid {
            return Err(RuntimeError::module_validation(
                "private reserved or native trait lacks an installed contract",
            ));
        }
    }
    if !missing.is_empty() || !companions.is_empty() {
        return Err(RuntimeError::module_validation(
            "language foundation is missing a required role",
        ));
    }
    Ok(())
}

/// Linked verification already matched every unique carried reference to its reachable
/// owner. The compiler may add private interface requirements beyond this installed subset.
pub(super) fn validate_expected_traits(
    expected: &BTreeSet<DefinitionId>,
    pins: &BTreeMap<DefinitionId, TraitDef>,
    module: &BytecodeModule,
) -> Result<(), RuntimeError> {
    let mut matched = 0;
    for reference in &module.trait_references {
        let id = &reference.declaration;
        if expected.contains(id) && pins.get(id) == Some(&reference.abi) {
            matched += 1;
        }
    }
    if matched != expected.len() {
        return Err(RuntimeError::module_validation(
            "source trait references differ from their installed module contracts",
        ));
    }
    Ok(())
}

pub(super) fn validate(
    required: &DeclarationCatalog,
    program: &VerifiedProgram,
    provider: &BytecodeModule,
    checked_source: bool,
) -> Result<(), RuntimeError> {
    // Each dependency must be carried by the importing provider or reachable
    // through its checked dependency edges, not merely present in the image.
    let mut owners = HashMap::from([(&provider.identity, provider)]);
    let mut pending = provider.dependencies.clone();
    while let Some(slot) = pending.pop() {
        let module = &program.modules()[slot.index()];
        if owners.insert(&module.identity, module).is_none() {
            pending.extend_from_slice(&module.dependencies);
        }
    }
    let owner = |id: &DefinitionId| owners.get(id.module()).copied();
    for (id, expected) in required.types.iter() {
        let actual = owner(id).and_then(|module| {
            type_contract(&module.identity, &module.public_items, id).or_else(|| {
                if !checked_source || required.authored_origin(id.module()).is_some() {
                    return None;
                }
                module
                    .private_types
                    .iter()
                    .find_map(|record| (record.declaration == *id).then_some(&record.definition))
            })
        });
        if actual != Some(expected) {
            return Err(RuntimeError::module_validation(format!(
                "native type {} differs from its registered contract",
                expected.name
            )));
        }
    }
    for (id, expected) in required.traits.iter() {
        if !owner(id)
            .and_then(|module| {
                trait_contract(
                    &module.identity,
                    &module.public_items,
                    &module.trait_contracts,
                    id,
                )
            })
            .is_some_and(|actual| matching::trait_contract(id, expected, actual))
        {
            return Err(RuntimeError::module_validation(format!(
                "native dependency {} differs from its registered trait contract",
                expected.name
            )));
        }
    }
    for (id, expected) in required.declarations.iter() {
        if !owner(id).is_some_and(|module| {
            module
                .native_declarations
                .iter()
                .any(|actual| actual.declaration == *id && matching::declaration(expected, actual))
        }) {
            return Err(RuntimeError::module_validation(
                "native dependency differs from its registered template contract",
            ));
        }
    }
    for (id, expected) in required.implementations.iter() {
        let matches = owner(id).is_some_and(|module| {
            module.public_items.iter().any(|item| match item {
                PublicItem::InterfaceTable(actual) => implementation_matches(id, expected, actual),
                PublicItem::InherentTable(actual) => inherent_matches(id, expected, actual),
                _ => false,
            }) || (checked_source
                && expected.trait_type.is_none()
                && source_inherent_header_matches(id, expected, module))
        });
        if !matches {
            return Err(RuntimeError::module_validation(
                "native dependency differs from its registered implementation contract",
            ));
        }
    }
    Ok(())
}

// Private inherent methods are checked independently as Native declarations;
// the named record owns the header without granting exports.
fn source_inherent_header_matches(
    id: &DefinitionId,
    expected: &ImplDecl,
    module: &BytecodeModule,
) -> bool {
    module.named_declarations.iter().any(|record| {
        &record.declaration == id
            && matches!(&record.contract,
                NamedContract::Implementation(header)
                    if header.trait_type.is_none()
                        && header.receiver == expected.for_type
                        && header.generic_params == expected.generic_params
                        && header.bounds == expected.bounds
            )
    })
}

pub(super) fn implementation_matches(
    id: &DefinitionId,
    expected: &ImplDecl,
    actual: &InterfaceTable,
) -> bool {
    // The compiler materializes omitted defaults on its real executable table.
    // Match the registered header and every explicit native method; defaults are
    // independently checked against the exact carried trait/template contracts.
    actual.key.authored() == Some(id)
        && actual.generic_params == expected.generic_params
        && actual.bounds == expected.bounds
        && actual.for_type == expected.for_type
        && actual.associated_type_families.is_empty()
        && actual.associated_consts.is_empty()
        && matches!((actual.trait_type).kind(), TyKind::Trait(interface) if Some(interface) == expected.trait_type.as_ref())
        && matching::implementation_methods(id, expected, &actual.methods)
}

fn inherent_matches(id: &DefinitionId, expected: &ImplDecl, actual: &InherentTable) -> bool {
    expected.trait_type.is_none()
        && &actual.declaration == id
        && actual.generic_params == expected.generic_params
        && actual.bounds == expected.bounds
        && actual.for_type == expected.for_type
        && matching::implementation_methods(id, expected, &actual.methods)
}

#[cfg(test)]
mod tests {
    use super::{inherent_matches, validate_installed_values};
    use crate::test_support::bytecode::load_bytecode;
    use crate::test_support::native::program::ProgramFixture;
    use crate::{Runtime, RuntimeConfig, module::VerifiedProgram};
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_bytecode::{module::BytecodeModule, program::ModuleRef};
    use kagari_compiler::source::{admission::CheckedCompilation, lower::module_contract};
    use kagari_core_source::{include_foundation, packaged_modules};
    use kagari_exec::declarations::{
        FnDecl, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
        module::{ImplDecl, ModuleDecl},
    };
    use kagari_exec::{
        exec_types::{PublicItem, inherent::InherentTable},
        layout::{EnumLayout, EnumVariantLayout},
    };
    use kagari_sema::analysis::AnalysisDatabase;
    use kagari_types::{
        declaration::{FnSignatureCore, Param, VariantDef},
        language::{Protocol, binding},
        scalar::BuiltinType,
        ty::{GenericBound, GenericParam, NominalTy, Ty},
    };

    #[test]
    fn registered_impl_methods_drop_only_exact_enclosing_obligations() {
        let root = DefinitionId::root(ModuleIdentity::single_file("bounded.kgr").clone()).unwrap();
        let child = |parent: &DefinitionId, kind, name| parent.child(kind, name, 0).unwrap();
        let implementation = child(&root, DefinitionKind::Impl, "");
        let method = child(&implementation, DefinitionKind::Method, "check");
        let interface = child(&root, DefinitionKind::Trait, "Check");
        let outer = GenericParam {
            owner: (&implementation).into(),
            position: 0,
        };
        let local = GenericParam {
            owner: (&method).into(),
            position: 0,
        };
        let receiver = Ty::array(Box::new(outer.as_type()));
        let constraint = |argument| NominalTy {
            declaration: interface.clone(),
            arguments: vec![argument],
            associated_types: Default::default(),
        };
        let inherited = constraint(Ty::builtin(BuiltinType::I32));
        let own = constraint(local.as_type());
        let bound = |constraints| GenericBound {
            ty: outer.as_type(),
            constraints,
        };
        let member = FnDecl {
            implementation: CallableImplementation::Native(method),
            host_policy: None,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "check".into(),
                generic_params: vec![local.clone()],
                bounds: vec![bound(vec![own.clone()])],
                params: vec![Param {
                    name: "self".into(),
                    ty: receiver.clone(),
                    mutable: false,
                }],
                return_type: Ty::builtin(BuiltinType::Bool),
            },
        };
        let mut table = InherentTable {
            declaration: implementation.clone(),
            name: "array".into(),
            generic_params: vec![outer.clone()],
            bounds: vec![bound(vec![inherited.clone()])],
            for_type: receiver.clone(),
            methods: vec![member.clone()],
        };
        let registered = ImplDecl {
            generic_params: vec![outer.clone()],
            bounds: table.bounds.clone(),
            trait_type: None,
            for_type: receiver,
            methods: vec![FnDecl {
                signature: FnSignatureCore {
                    generic_params: vec![outer.clone(), local],
                    bounds: vec![bound(vec![inherited, own])],
                    ..member.signature
                },
                ..member
            }],
        };
        let matches = |table: &InherentTable| inherent_matches(&implementation, &registered, table);
        assert!(matches(&table));
        let missing = table.methods[0].signature.bounds.pop().unwrap();
        assert!(!matches(&table), "method-only obligation was lost");
        table.methods[0].signature.bounds.push(missing);
        table.bounds.clear();
        assert!(!matches(&table), "enclosing obligation was lost");
    }

    fn option_schema(owner: DefinitionId) -> TypeDef {
        let parameter = GenericParam {
            owner: owner.into(),
            position: 0,
        };
        TypeDef {
            name: "Option".into(),
            kind: TypeDefKind::Enum,
            variants: vec![
                VariantDef {
                    name: "Some".into(),
                    reports_failure: false,
                    shape: Default::default(),
                    payload: vec![parameter.as_type()],
                },
                VariantDef {
                    name: "None".into(),
                    reports_failure: false,
                    shape: Default::default(),
                    payload: vec![],
                },
            ],
            generic_params: vec![parameter],
            bounds: vec![],
            fields: vec![],
        }
    }

    #[test]
    fn source_option_requires_a_public_schema_with_the_canonical_payload() {
        let name = binding::option_declaration();
        let owner = name.clone();
        let mut option = option_schema(owner.clone());
        let load = |public_items, private_types| {
            let program = ProgramFixture {
                root: ModuleRef::new(0),
                exports: Default::default(),
                modules: vec![BytecodeModule {
                    identity: name.module().clone(),
                    public_items,
                    private_types,
                    ..Default::default()
                }],
            }
            .build();
            let input = program;
            load_bytecode(&mut Runtime::default(), "option", input)
        };
        load(vec![PublicItem::Type(option.clone())], vec![]).unwrap();
        let hidden = TypeDeclaration {
            declaration: owner,
            definition: option.clone(),
        };
        let error = load(vec![], vec![hidden]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("missing or invalid public comparison enum"),
            "{error}"
        );
        option.variants[0].payload.clear();
        let error = load(vec![PublicItem::Type(option)], vec![]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("missing or invalid public comparison enum"),
            "{error}"
        );
    }

    fn comparison_fixture() -> BytecodeModule {
        let cancel = Default::default();
        let sources = packaged_modules();
        let identity = Protocol::Ord.module();
        let cmp = sources
            .iter()
            .find(|m| m.module_identity() == &identity)
            .unwrap();
        let mut db = AnalysisDatabase::default();
        let source = include_foundation(Default::default(), &cancel).unwrap();
        let snapshot = db.snapshot(source, &cancel).unwrap();
        let checked = snapshot.check_program(cmp.id(), &cancel).unwrap();
        let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
        let items = module_contract(input.module(input.root()).unwrap(), &cancel)
            .unwrap()
            .public_items;
        let ordering = binding::ordering_declaration();
        let schema = items
            .into_iter()
            .find_map(|item| match item {
                PublicItem::Type(ty) if ty.name == "Ordering" => Some(ty),
                _ => None,
            })
            .unwrap();
        let layout = EnumLayout {
            declaration: ordering.clone(),
            arguments: vec![],
            variants: schema
                .variants
                .iter()
                .map(|variant| EnumVariantLayout {
                    declaration: ordering
                        .child(DefinitionKind::Variant, &variant.name, 0)
                        .unwrap(),
                    reports_failure: variant.reports_failure,
                    payload: variant.payload.clone(),
                    shape: variant.shape.clone(),
                })
                .collect(),
        };
        BytecodeModule {
            identity,
            public_items: vec![PublicItem::Type(schema)],
            enumerations: vec![layout],
            ..Default::default()
        }
    }

    #[test]
    fn comparison_requires_option_in_its_own_dependency_closure() {
        let name = binding::option_declaration();
        let option = name.clone();
        let mut cmp = comparison_fixture();
        cmp.dependencies.push(ModuleRef::new(2));
        let mut modules = vec![
            BytecodeModule {
                identity: ModuleIdentity::single_file("consumer"),
                dependencies: vec![ModuleRef::new(1), ModuleRef::new(3)],
                ..Default::default()
            },
            cmp,
            BytecodeModule {
                identity: ModuleIdentity::single_file("bridge"),
                dependencies: vec![ModuleRef::new(3)],
                ..Default::default()
            },
            BytecodeModule {
                identity: name.module().clone(),
                public_items: vec![PublicItem::Type(option_schema(option))],
                ..Default::default()
            },
        ];
        let load = |modules| {
            let program = ProgramFixture {
                root: ModuleRef::new(0),
                modules,
                exports: Default::default(),
            }
            .build();
            let verified = VerifiedProgram::new(program, &Default::default()).unwrap();
            validate_installed_values(&Default::default(), None, &verified.modules()[1], &verified)
        };
        load(modules.clone()).unwrap();
        // The root still reaches both owners. Only the comparison owner's verified
        // dependency path to the Option schema is lost.
        modules[2].dependencies.clear();
        let error = load(modules).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("comparison requires the reachable public Option declaration"),
            "{error}"
        );
    }

    #[test]
    fn uninstalled_external_schema_cannot_publish_a_source_free_module() {
        let mut declaration = ModuleDecl::new(ModuleIdentity::new("example", ["roots"]).unwrap());
        let definition = TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
                path_access: PathAccess::ReadWrite,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        };
        declaration.types.push(definition.clone());

        let id = declaration
            .definition(DefinitionKind::HostType, "Player")
            .unwrap();
        let program = ProgramFixture {
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule {
                identity: declaration.identity,
                public_items: vec![PublicItem::Type(definition.clone())],
                external_types: vec![TypeDeclaration {
                    declaration: id,
                    definition,
                }],
                ..Default::default()
            }],
            exports: Default::default(),
        }
        .build();
        let input = program;
        let mut runtime = Runtime::new(RuntimeConfig::default());
        let error = load_bytecode(&mut runtime, "external", input).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("external type dependency lacks its exact installed contract"),
            "{error}"
        );
        assert_eq!(runtime.modules().loaded_count(), 0);
    }
}
