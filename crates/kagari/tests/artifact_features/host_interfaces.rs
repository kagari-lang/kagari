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
    artifact::{CompactArtifact, PackageBytes},
    program::{
        CompactModule, CompactProgram, CompactTarget, CompactVTable, ModuleRef,
        contract::{Row, Table},
    },
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_runtime::compact::{
    CompactProviders, Declared, HostDeclaration, HostRoot, LinkError, NativeLinkFault,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::assert_matches;

fn exercise(
    bytes: &[PackageBytes],
    provider: ExecutableModule,
    expected: &[i32],
    cancel: &CancellationToken,
) {
    let (engine, schema) = compact::install::<Read>(provider, cancel);
    let program = engine.link(compact::decode(bytes, cancel), cancel).unwrap();
    let run = program
        .bind::<(HostRoot<Counter, Declared>,), i32>("run")
        .unwrap();
    let trace = Trace::default();
    let mut actor = program.runtime(Default::default());
    let registration = actor
        .register_host_as::<Counter, _>(&schema, trace.clone())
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
    let table = reader(module);
    let applied = &table.view;
    assert_eq!(
        applied.associated_types.values().collect::<Vec<_>>(),
        [&Ty::builtin(BuiltinType::I32)]
    );
    assert_eq!(table.receiver, Ty::host(Counter::declaration()));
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

fn reader(module: &CompactModule) -> &Table {
    module
        .vtables
        .iter()
        .filter_map(CompactVTable::definition)
        .find(|table| table.view.declaration.name() == Some("Reader"))
        .unwrap()
}

fn require_invalid(program: CompactProgram, reason: &'static str, cancel: &CancellationToken) {
    assert_matches!(
        VerifiedCompactProgram::new(program, cancel).unwrap_err(),
        VerifyError::InvalidProduct { reason: actual, .. } if actual == reason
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
    let index = original.modules[owner]
        .vtables
        .iter()
        .position(|row| row.definition() == Some(reader(&original.modules[owner])))
        .unwrap();
    let amend = |program: &mut CompactProgram, change: &dyn Fn(&mut Table)| {
        let CompactVTable::Definition(table) = &mut program.modules[owner].vtables[index] else {
            panic!("supplier row")
        };
        change(table);
    };
    let mut changed = original.clone();
    amend(&mut changed, &|table| {
        table.view.associated_types.clear();
    });
    require_invalid(changed, "missing closed interface view", &cancel);
    let mut changed = original.clone();
    amend(&mut changed, &|table| table.targets.clear());
    require_invalid(changed, "dispatch table visibility or arity", &cancel);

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
    // The register shape and receiver must match, but an installed free
    // function can replace a same-signature method in a rewritten table.
    let slot = Row::new(ModuleRef::new(owner), import);
    amend(&mut changed, &|table| {
        table.targets[0] = CompactTarget::Native(slot)
    });
    let mut invalid = changed.clone();
    invalid.modules[owner].native_imports[import]
        .signature
        .params
        .swap(0, 1);
    require_invalid(invalid, "interface implementation signature", &cancel);
    let verified = VerifiedCompactProgram::new(changed, &cancel).unwrap();
    let bytes = CompactArtifact::from_verified(verified, &cancel)
        .unwrap()
        .to_packages(&cancel)
        .unwrap();
    exercise(&bytes, provider, &[0, 20, 0, 22], &cancel);
}

#[test]
fn host_associated_bounds_without_calls_supply_no_executable_authority() {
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
    let module = verified
        .program()
        .modules
        .iter()
        .find(|module| module.identity == provider.identity)
        .unwrap();
    assert!(
        module
            .vtables
            .iter()
            .filter_map(CompactVTable::definition)
            .all(|row| row.view.declaration.name() != Some("Describe"))
    );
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
    let run = program
        .bind::<(HostRoot<Counter, Declared>,), i64>("run")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let trace = Trace::default();
    let registration = actor
        .register_host_as::<Counter, _>(&schema, trace.clone())
        .unwrap();
    let root = actor.root_host(&registration).unwrap();
    assert!(trace.lock().unwrap().is_empty());
    assert_eq!(actor.call_with_cancel(run, (&root,), &cancel).unwrap(), 42);
    assert_eq!(*trace.lock().unwrap(), [42]);
}
