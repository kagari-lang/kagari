//! Shape and ownership of the built-in Default declaration and its implementations.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::compact::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_core_image::PAIR as CORE_PAIR;
use kagari_core_source::include_foundation;
use kagari_exec::{declarations::callable::CallableImplementation, exec_types::PublicItem};
use kagari_sema::{compile_input::provider::project_provider_modules, db::SemanticDb};
use kagari_types::{
    callable::CallableKind,
    language::binding::option_declaration,
    ty::{Ty, TyKind},
};
use std::collections::BTreeSet;

fn default_declaration() -> DefinitionId {
    DefinitionId::root(ModuleIdentity::new("kagari-core", ["default"]).unwrap())
        .unwrap()
        .child(DefinitionKind::Trait, "Default", 0)
        .unwrap()
}

fn bundled_core(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (program, source) = CompactArtifact::from_bytes(CORE_PAIR.0, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    program
}

#[test]
fn core_default_inventory_has_owned_bindings_and_unbounded_elements() {
    let cancel = CancellationToken::default();
    let input = include_foundation(Default::default(), &cancel).unwrap();
    let files = [
        ("kagari-alloc", "string"),
        ("kagari-core", "char"),
        ("kagari-core", "num"),
    ]
    .map(|(package, name)| {
        input
            .module(&ModuleIdentity::new(package, [name]).unwrap())
            .unwrap()
            .id()
    });
    let signatures = SemanticDb::default().snapshot(input, &cancel).unwrap();
    let providers = project_provider_modules(&signatures, files, &cancel).unwrap();
    let path = default_declaration();
    let mut inventory = BTreeSet::new();
    for provider in providers {
        for (owner, implementation) in provider.implementations {
            let Some(interface) = &implementation.trait_type else {
                continue;
            };
            if interface.declaration != path {
                continue;
            }
            assert!(interface.arguments.is_empty());
            assert!(interface.associated_types.is_empty());
            assert!(implementation.bounds.is_empty());
            assert!(implementation.generic_params.is_empty());
            let TyKind::Builtin(kind) = implementation.for_type.kind() else {
                panic!("scalar default")
            };
            let name = format!("{kind:?}");
            let expected = match name.as_str() {
                "String" => ModuleIdentity::new("kagari-alloc", ["string"]).unwrap(),
                "Char" => ModuleIdentity::new("kagari-core", ["char"]).unwrap(),
                _ => ModuleIdentity::new("kagari-core", ["num"]).unwrap(),
            };
            assert_eq!(provider.identity, expected);
            let [method] = implementation.methods.as_slice() else {
                panic!("one default method")
            };
            assert_eq!(method.signature.name, "default");
            assert!(method.signature.params.is_empty());
            assert!(method.signature.bounds.is_empty());
            assert!(method.signature.generic_params.is_empty());
            assert_eq!(method.signature.return_type, Ty::builtin(*kind));
            assert_eq!(method.kind, CallableKind::Native);
            let id = owner.child(DefinitionKind::Method, "default", 0).unwrap();
            let declared = provider
                .native_signatures
                .iter()
                .find(|(target, _)| target == &id)
                .map(|(_, signature)| signature);
            assert_eq!(declared, Some(method));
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
    let core = bundled_core(&cancel);
    let option_id = option_declaration();
    let option = core
        .program()
        .modules
        .iter()
        .find(|m| &m.identity == option_id.module())
        .unwrap();
    let table = option.contract.public_items.iter().find_map(|item| match item {
        PublicItem::InterfaceTable(table) if matches!((table.trait_type).kind(), TyKind::Trait(tr) if tr.declaration == path) => Some(table),
        _ => None,
    }).unwrap();
    let [element] = table.generic_params.as_slice() else {
        panic!("one element parameter")
    };
    assert!(table.bounds.is_empty());
    let TyKind::Enum(receiver) = table.for_type.kind() else {
        panic!("enum default")
    };
    assert_eq!(receiver.declaration, option_id);
    assert_eq!(receiver.arguments, [element.as_type()]);
    let [method] = table.methods.as_slice() else {
        panic!("one default method")
    };
    assert_eq!(method.implementation, CallableImplementation::Script);
    assert_eq!(method.signature.return_type, table.for_type);
}

#[test]
fn core_default_is_one_required_static_method() {
    let core = bundled_core(&CancellationToken::default());
    let path = default_declaration();
    let owner = core
        .program()
        .modules
        .iter()
        .find(|m| &m.identity == path.module())
        .unwrap();
    let [PublicItem::Trait(contract)] = owner.contract.public_items.as_slice() else {
        panic!("one authored Default trait")
    };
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
    assert_eq!(method.signature.name, "default");
    assert_eq!(method.implementation, CallableImplementation::Required);
    assert!(method.signature.params.is_empty());
    assert!(method.signature.generic_params.is_empty());
    assert!(method.signature.bounds.is_empty());
    assert_eq!(method.signature.return_type, Ty::self_type(path.clone()));
}
