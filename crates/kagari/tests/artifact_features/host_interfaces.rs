//! Authored Host interface contracts checked independently of their Rust installation.
#[path = "host_interfaces/compact.rs"]
mod compact;
#[path = "host_interfaces/nested.rs"]
mod nested;
#[path = "host_interfaces/reentry.rs"]
mod reentry;

use compact::{CLIENT, COUNTER, Counter, READER, Read, ReadWide, Trace};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactProgram, CompactTarget},
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_exec::{
    declarations::executable::ExecutableModule,
    exec_types::{InterfaceTable, PublicItem, bridges::InterfaceTableKey, named::NamedContract},
};
use kagari_runtime::compact::{
    CompactProviders, HostDeclaration, HostRoot, LinkError, NativeLinkFault,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn exercise(
    bytes: &[u8],
    provider: ExecutableModule,
    expected: &[i32],
    cancel: &CancellationToken,
) {
    let (engine, schema) = compact::install::<Read>(provider, cancel);
    let program = engine.link(compact::decode(bytes, cancel), cancel).unwrap();
    let run = program.bind::<(HostRoot<Counter>,), i32>("run").unwrap();
    let trace = Trace::default();
    let mut actor = program.runtime(Default::default());
    let registration = actor
        .register_host::<Counter, _>(&schema, trace.clone())
        .unwrap();
    let root = actor.root_host(&registration).unwrap();
    assert!(trace.lock().unwrap().is_empty());
    assert_eq!(actor.call_with_cancel(run, (&root,), cancel).unwrap(), 42);
    assert_eq!(*trace.lock().unwrap(), expected);
}

#[test]
fn host_associated_types_and_dynamic_interfaces_share_the_host_call_boundary() {
    let cancel = CancellationToken::default();
    let provider = compact::counter_evidence(BuiltinType::I32, true);
    let bytes = compact::emit(&[], READER, COUNTER, CLIENT, provider.clone(), &cancel);
    let uninstalled = CompactProviders::core(&cancel).unwrap().into_engine();
    assert!(matches!(
        uninstalled.link(compact::decode(&bytes, &cancel), &cancel),
        Err(LinkError::HostSchema { declaration, .. }) if declaration == Counter::declaration()
    ));

    let product = compact::decode(&bytes, &cancel);
    let module = product
        .program()
        .modules
        .iter()
        .find(|module| module.identity == provider.identity)
        .unwrap();
    let table = abi(&module.contract.public_items, "Reader");
    let TyKind::Trait(applied) = table.trait_type.kind() else {
        panic!("applied Host receiver interface");
    };
    assert_eq!(
        applied.associated_types.values().collect::<Vec<_>>(),
        [&Ty::builtin(BuiltinType::I32)]
    );
    assert_eq!(table.for_type, Ty::host(Counter::declaration()));
    exercise(&bytes, provider, &[0, 20, 0, 22], &cancel);
}

#[test]
fn host_child_interfaces_upcast_through_precompiled_parent_bridges() {
    let cancel = CancellationToken::default();
    let provider = compact::counter_evidence(BuiltinType::I32, false);
    let bytes = compact::emit(
        &[],
        READER,
        include_str!("../fixtures/host_interfaces/counter-child.kgr"),
        include_str!("../fixtures/host_interfaces/client-child.kgr"),
        provider.clone(),
        &cancel,
    );
    exercise(&bytes, provider, &[0, 20, 22], &cancel);
}

#[test]
fn imported_host_interfaces_preserve_generic_inputs_and_associated_outputs() {
    let cancel = CancellationToken::default();
    let provider = compact::counter_evidence(BuiltinType::I32, false);
    let bytes = compact::emit(
        &["api"],
        include_str!("../fixtures/host_interfaces/reader-generic.kgr"),
        include_str!("../fixtures/host_interfaces/counter-generic.kgr"),
        include_str!("../fixtures/host_interfaces/client-generic.kgr"),
        provider.clone(),
        &cancel,
    );
    exercise(&bytes, provider, &[0, 42], &cancel);
}

fn abi<'a>(items: &'a [PublicItem], trait_name: &str) -> &'a InterfaceTable {
    items
        .iter()
        .find_map(|item| {
            let PublicItem::InterfaceTable(table) = item else {
                return None;
            };
            matches!(table.trait_type.kind(), TyKind::Trait(ty) if ty.declaration.name() == Some(trait_name))
                .then_some(table.as_ref())
        })
        .unwrap()
}

fn require_invalid(program: CompactProgram, reason: &'static str, cancel: &CancellationToken) {
    assert_eq!(
        VerifiedCompactProgram::new(program, cancel).unwrap_err(),
        VerifyError::InvalidProduct(reason)
    );
}

#[test]
fn invalid_host_associated_schemas_and_dispatch_targets_are_rejected() {
    let cancel = CancellationToken::default();
    let provider = compact::counter_evidence(BuiltinType::I32, true);
    let bytes = compact::emit(&[], READER, COUNTER, CLIENT, provider.clone(), &cancel);
    let verified = compact::decode(&bytes, &cancel);
    let original = verified.program();
    let owner = original
        .modules
        .iter()
        .position(|module| module.identity == provider.identity)
        .unwrap();
    let table = abi(&original.modules[owner].contract.public_items, "Reader");
    let implementation = table.key.authored().unwrap();
    let original_trait = table.trait_type.clone();

    for value in [None, Some(BuiltinType::F32), Some(BuiltinType::I64)] {
        let mut changed = original.clone();
        let contract = &mut changed.modules[owner].contract;
        let TyKind::Trait(mut applied) = original_trait.kind().clone() else {
            panic!("applied Host receiver interface");
        };
        if let Some(ty) = value {
            *applied.associated_types.values_mut().next().unwrap() = Ty::builtin(ty);
        } else {
            applied.associated_types.clear();
        }
        let replacement = Ty::interface(applied);
        for item in &mut contract.public_items {
            if let PublicItem::InterfaceTable(table) = item
                && table.key.authored() == Some(implementation)
            {
                table.trait_type = replacement.clone();
            }
        }
        for item in &mut contract.named_declarations {
            if &item.declaration == implementation {
                let NamedContract::Implementation(header) = &mut item.contract else {
                    panic!("implementation header");
                };
                header.trait_type = Some(replacement.clone());
            }
        }
        require_invalid(changed, "interface implementation ABI", &cancel);
    }

    let mut changed = original.clone();
    let module = &mut changed.modules[owner];
    for item in &mut module.contract.public_items {
        if let PublicItem::InterfaceTable(table) = item
            && table.key.authored() == Some(implementation)
        {
            let TyKind::Trait(applied) = table.trait_type.kind() else {
                panic!("applied Host receiver interface");
            };
            table.key = InterfaceTableKey::intrinsic(
                module.identity.clone(),
                table.for_type.clone(),
                applied.clone(),
            );
        }
    }
    require_invalid(
        changed,
        "invalid or unsupported compact intrinsic interface bridge",
        &cancel,
    );

    let mut changed = original.clone();
    let table = changed.modules[owner]
        .vtables
        .iter_mut()
        .find(|table| table.application.key.authored() == Some(implementation))
        .unwrap();
    table.targets.clear();
    require_invalid(changed, "compact interface method table arity", &cancel);

    let record = original
        .modules
        .iter()
        .flat_map(|module| &module.native_imports)
        .find(|import| import.instance.declaration.name() == Some("record"))
        .unwrap();
    let mut changed = original.clone();
    let module = &mut changed.modules[owner];
    let import = module
        .native_imports
        .iter()
        .position(|import| import == record)
        .unwrap_or_else(|| {
            module.native_imports.push(record.clone());
            module.native_imports.len() - 1
        });
    let table = module
        .vtables
        .iter_mut()
        .find(|table| table.application.key.authored() == Some(implementation))
        .unwrap();
    table.targets[0] = CompactTarget::Native(import.try_into().unwrap());
    require_invalid(
        changed,
        "compact interface native target identity or role",
        &cancel,
    );
}

#[test]
fn host_associated_outputs_are_checked_against_trait_bounds_without_calls() {
    let cancel = CancellationToken::default();
    let provider = compact::bound_evidence();
    let bytes = compact::emit(
        &[],
        include_str!("../fixtures/host_interfaces/reader-bounds.kgr"),
        include_str!("../fixtures/host_interfaces/counter-bounds.kgr"),
        include_str!("../fixtures/host_interfaces/client-bounds.kgr"),
        provider.clone(),
        &cancel,
    );
    let verified = compact::decode(&bytes, &cancel);
    let mut changed = verified.program().clone();
    let module = changed
        .modules
        .iter_mut()
        .find(|module| module.identity == provider.identity)
        .unwrap();
    let proof = abi(&module.contract.public_items, "Describe")
        .key
        .authored()
        .unwrap()
        .clone();
    module.contract.public_items.retain(|item| {
        !matches!(item, PublicItem::InterfaceTable(table) if table.key.authored() == Some(&proof))
    });
    module.contract.named_declarations.retain(|record| {
        record.declaration != proof && record.declaration.parent() != Some(&proof)
    });
    module
        .contract
        .native_declarations
        .retain(|record| record.declaration.parent() != Some(&proof));
    require_invalid(changed, "associated implementation output bounds", &cancel);
}

#[test]
fn dynamic_host_calls_enforce_permissions_and_registered_output_contracts() {
    let cancel = CancellationToken::default();
    let provider = compact::counter_evidence(BuiltinType::I32, true);
    let bytes = compact::emit(&[], READER, COUNTER, CLIENT, provider.clone(), &cancel);
    let compatible = compact::install::<Read>(provider, &cancel).0;
    assert!(
        compatible
            .link(compact::decode(&bytes, &cancel), &cancel)
            .is_ok()
    );

    let wide = compact::counter_evidence(BuiltinType::I64, true);
    let (incompatible, schema) = compact::install::<ReadWide>(wide.clone(), &cancel);
    let Err(error) = incompatible.link(compact::decode(&bytes, &cancel), &cancel) else {
        panic!("linked an incompatible Host associated output");
    };
    assert!(
        matches!(&error, LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch }
            if declaration.name() == Some("read")),
        "{error:?}"
    );

    // The independently installed wide contract is itself valid.
    let bytes = compact::emit(
        &[],
        READER,
        include_str!("../fixtures/host_interfaces/counter-wide.kgr"),
        include_str!("../fixtures/host_interfaces/client-wide.kgr"),
        wide,
        &cancel,
    );
    let program = incompatible
        .link(compact::decode(&bytes, &cancel), &cancel)
        .unwrap();
    let run = program.bind::<(HostRoot<Counter>,), i64>("run").unwrap();
    let mut actor = program.runtime(Default::default());
    let trace = Trace::default();
    let registration = actor
        .register_host::<Counter, _>(&schema, trace.clone())
        .unwrap();
    let root = actor.root_host(&registration).unwrap();
    assert!(trace.lock().unwrap().is_empty());
    assert_eq!(actor.call_with_cancel(run, (&root,), &cancel).unwrap(), 42);
    assert_eq!(*trace.lock().unwrap(), [42]);
}
