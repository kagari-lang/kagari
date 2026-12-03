//! Independently checked declaration ownership and Runtime storage admission.
use crate::{authored_standard, identity, namespaces};
use kagari_common::identity::DefinitionKind;
use kagari_compiler::source::core_library;
use kagari_contract::types::PublicItem;
use kagari_hir::{analysis::AnalysisDatabase, compile_input::provider::project_provider_modules};
use kagari_runtime::native::{
    builder::ModuleBuilder, catalog::DeclarationCatalog, storage::NativeStorage,
};
use kagari_types::{callable::CallableImplementation, ty::Ty};
use std::collections::BTreeSet;

kagari_runtime::native_data! { struct EmptyPayload {} }

#[test]
fn declaration_storage_binding_preserves_local_contract() {
    let catalog = DeclarationCatalog::default();
    let storage = NativeStorage::data::<EmptyPayload>();
    let mut module = ModuleBuilder::new("example::storage", &catalog).unwrap();
    let mut ty = module.define_type("Payload").unwrap();
    ty.native_storage(storage.clone()).unwrap();
    let payload = ty.finish().unwrap();
    let declaration = module.finish().unwrap().to_declaration();
    let builder = || {
        ModuleBuilder::from_declaration(declaration.clone(), &catalog, Default::default()).unwrap()
    };
    assert!(
        builder().finish().is_err(),
        "declarations alone cannot install payloads"
    );
    let mut module = builder();
    assert!(
        module
            .bind_storage(&payload, NativeStorage::task_scope())
            .is_err()
    );
    module.bind_storage(&payload, storage.clone()).unwrap();
    assert!(module.bind_storage(&payload, storage.clone()).is_err());
    module.finish().unwrap();
    let mut foreign = ModuleBuilder::new("example::foreign_storage", &catalog).unwrap();
    assert!(foreign.bind_storage(&payload, storage).is_err());
    foreign.finish().unwrap();
}

#[test]
fn standard_default_inventory_has_owned_bindings_and_unbounded_elements() {
    let (input, _) = authored_standard::capture("defaults.kgr", "", false, &[]);
    let files = [
        ("alloc", "string_defaults"),
        ("core", "char"),
        ("core", "num"),
    ]
    .map(|(package, name)| {
        input
            .module(&namespaces::module(package, name).unwrap())
            .unwrap()
            .id()
    });
    let cancel = Default::default();
    let signatures = AnalysisDatabase::default()
        .signatures(input, &cancel)
        .unwrap();
    let providers = project_provider_modules(&signatures, files, &cancel).unwrap();
    let path = identity::trait_id("Default");
    let mut inventory = BTreeSet::new();
    for provider in providers {
        let default_id = provider.definitions.lookup(&path).unwrap();
        for (owner, implementation) in provider.implementations {
            let Some(interface) = &implementation.trait_type else {
                continue;
            };
            if interface.declaration != default_id {
                continue;
            }
            assert!(interface.arguments.is_empty());
            assert!(interface.associated_types.is_empty());
            assert!(implementation.bounds.is_empty());
            assert!(implementation.generic_params.is_empty());
            let Ty::Builtin(kind) = implementation.for_type else {
                panic!("scalar default")
            };
            let name = format!("{kind:?}");
            let expected = match name.as_str() {
                "String" => namespaces::module("alloc", "string_defaults").unwrap(),
                "Char" => namespaces::module("core", "char").unwrap(),
                _ => namespaces::module("core", "num").unwrap(),
            };
            assert_eq!(provider.identity, expected);
            let [method] = implementation.methods.as_slice() else {
                panic!("one default method")
            };
            assert_eq!(method.name, "default");
            assert!(method.params.is_empty());
            assert!(method.bounds.is_empty());
            assert!(method.generic_params.is_empty());
            assert_eq!(method.return_type, Ty::Builtin(kind));
            let CallableImplementation::Native(binding) = method.implementation else {
                panic!("Native default")
            };
            assert_eq!(
                provider
                    .definitions
                    .lookup_child(owner, DefinitionKind::Method, "default", 0),
                Some(binding)
            );
            assert!(inventory.insert(name));
        }
    }
    assert_eq!(
        inventory,
        [
            "Unit", "Bool", "I8", "I16", "I32", "I64", "U8", "U16", "U32", "U64", "F32", "F64",
            "String", "Char"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
    // Option<T> has an unbounded Script default in core, not a native binding.
    let core = core_library::verified().unwrap();
    let option = core
        .program()
        .modules
        .iter()
        .find(|m| m.identity == namespaces::type_owner("Option"))
        .unwrap();
    let id = core.definitions().lookup(&path).unwrap();
    let table = option.public_items.iter().find_map(|item| match item {
        PublicItem::InterfaceTable(table) if matches!(&table.trait_type, Ty::Trait(tr) if tr.declaration == id) => Some(table),
        _ => None,
    }).unwrap();
    let [element] = table.generic_params.as_slice() else {
        panic!("one element parameter")
    };
    assert!(table.bounds.is_empty());
    let Ty::Enum(receiver) = &table.for_type else {
        panic!("enum default")
    };
    assert_eq!(
        receiver.declaration,
        core.definitions()
            .lookup(&identity::type_id("Option", DefinitionKind::Enum))
            .unwrap()
    );
    assert_eq!(receiver.arguments, [element.as_type()]);
    let [method] = table.methods.as_slice() else {
        panic!("one default method")
    };
    assert_eq!(method.implementation, CallableImplementation::Script);
    assert_eq!(method.return_type, table.for_type);
}

#[test]
fn core_default_is_one_required_static_method() {
    let core = core_library::verified().unwrap();
    let path = identity::trait_id("Default");
    let owner = core
        .program()
        .modules
        .iter()
        .find(|m| &m.identity == path.module())
        .unwrap();
    let [PublicItem::Trait(contract)] = owner.public_items.as_slice() else {
        panic!("one authored Default trait")
    };
    let id = core.definitions().lookup(&path).unwrap();
    assert_eq!(contract.name, "Default");
    assert!(contract.conversion_adapter.is_none());
    assert!(contract.supertraits.is_empty());
    assert!(contract.generic_params.is_empty());
    assert!(contract.bounds.is_empty());
    assert!(contract.associated_consts.is_empty());
    assert!(contract.associated_types.is_empty());
    let [method] = contract.methods.as_slice() else {
        panic!("Default must have exactly one required static method");
    };
    assert_eq!(method.name, "default");
    assert_eq!(method.implementation, CallableImplementation::Required);
    assert!(method.params.is_empty());
    assert!(method.generic_params.is_empty());
    assert!(method.bounds.is_empty());
    assert_eq!(method.return_type, Ty::SelfType(id));
    assert!(!namespaces::is_language_module(&owner.identity));
    let trusted = crate::test_library::trait_ref("Default");
    assert_eq!(
        trusted
            .definitions()
            .resolve(trusted.id())
            .unwrap()
            .to_name(),
        path
    );
}
