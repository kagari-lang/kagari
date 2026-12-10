//! Stripped Std product and engine installation, built in a frontend-free consumer.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact, evidence::project_evidence, program::CompactTarget,
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::{PublicItem, named::NamedContract, trait_contract},
    native_import::NativeImport,
    updates::CallRequirement,
};
use kagari_runtime::{
    compact::{Limits, LinkError, NativeLinkFault},
    error::RuntimeErrorKind,
};
use kagari_stdlib::portable;
use std::{env, fs};

fn fixture(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let path = env::var_os("KAGARI_STANDARD_METHODS_ARTIFACT")
        .expect("run scripts/check_features.py --standard-only to emit the Std artifact");
    let bytes = fs::read(path).expect("read the freshly emitted Std artifact");
    let artifact = CompactArtifact::from_bytes(&bytes, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact.into_parts().0
}

fn assert_vec_native_routes(verified: &VerifiedCompactProgram) {
    let program = verified.program();
    let body = program
        .update_evidence
        .bodies
        .iter()
        .find(|body| body.requirement.origin.declaration.name() == Some("required_vec"))
        .unwrap();
    let direct = |name| {
        body.requirement
            .calls
            .iter()
            .find_map(|call| match call {
                CallRequirement::Native(witness)
                    if witness.import.instance.declaration.name() == Some(name) =>
                {
                    Some(&witness.import)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing direct native Vec::{name} call"))
    };
    let get = direct("get");
    let push = direct("push");
    let receiver = &get.signature.params[0];
    assert_eq!(&push.signature.result, receiver);

    // Inspect the actual verified table slots used by this body's CallInterface
    // instructions, not just the declarations or the result of running the calls.
    let dynamic = |interface, name| -> &NativeImport {
        let call = body
            .requirement
            .calls
            .iter()
            .find_map(|call| match call {
                CallRequirement::Interface(contract)
                    if contract.interface.declaration.name() == Some(interface)
                        && program.modules.iter().any(|module| {
                            trait_contract(
                                &module.identity,
                                &module.contract.public_items,
                                &module.contract.trait_contracts,
                                &contract.interface.declaration,
                            )
                            .is_some_and(|abi| {
                                abi.methods[contract.method_slot as usize].signature.name == name
                            })
                        }) =>
                {
                    Some(contract)
                }
                _ => None,
            })
            .unwrap();
        program
            .modules
            .iter()
            .flat_map(|module| module.vtables.iter().map(move |table| (module, table)))
            .filter(|(module, _)| &module.identity == call.interface.declaration.module())
            .find_map(|(module, table)| {
                let CompactTarget::Native(index) = table.targets.get(call.method_slot as usize)?
                else {
                    return None;
                };
                let import = &module.native_imports[usize::from(*index)];
                (import.instance.declaration.name() == Some(name)
                    && import.signature.params.first() == Some(receiver))
                .then_some(import)
            })
            .unwrap_or_else(|| panic!("missing Native table target for {interface}::{name}"))
    };
    let list_get = dynamic("List", "get");
    assert_ne!(get.binding, list_get.binding);
    assert_eq!(get.signature.result, list_get.signature.result);
    let list_push = dynamic("MutableList", "push");
    assert_ne!(push.binding, list_push.binding);
    assert_ne!(push.signature.result, list_push.signature.result);
}

#[test]
fn source_free_native_bindings_execute_and_release_scopes() {
    let cancel = CancellationToken::default();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let verified = fixture(&cancel);
    assert_vec_native_routes(&verified);
    let program = engine.link(verified, &cancel).unwrap();
    let methods = program.bind::<(), i32>("required_methods").unwrap();
    let vector = program.bind::<(), i32>("required_vec").unwrap();
    let mut actor = program.runtime(Limits {
        frames: 64,
        max_heap_bytes: 8 * 1024,
        ..Limits::default()
    });
    // String, array and Vec allocations share this heap budget. Leaked roots,
    // retained cursors or unrefunded sort scratch would exhaust it across calls.
    for _ in 0..128 {
        assert_eq!(actor.call(methods, (), &cancel).unwrap(), 42);
        assert_eq!(actor.call(vector, (), &cancel).unwrap(), 42);
    }
}

#[test]
fn source_free_list_sorting_copies_or_mutates_as_requested() {
    let cancel = CancellationToken::default();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(fixture(&cancel), &cancel).unwrap();
    let sorting = program.bind::<(), bool>("required_list_sorting").unwrap();
    let mut actor = program.runtime(Limits {
        max_heap_bytes: 8 * 1024,
        ..Limits::default()
    });
    for _ in 0..128 {
        assert!(actor.call(sorting, (), &cancel).unwrap());
    }
}

#[test]
fn source_free_hash_collections_dispatch_through_dynamic_views() {
    let cancel = CancellationToken::default();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(fixture(&cancel), &cancel).unwrap();
    let collections = program
        .bind::<(), i32>("required_hash_collections")
        .unwrap();
    let mut actor = program.runtime(Limits::default());
    assert_eq!(actor.call(collections, (), &cancel).unwrap(), 4313);
}

#[test]
fn source_free_deque_shuffle_and_math_use_checked_std_bindings() {
    let cancel = CancellationToken::default();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(fixture(&cancel), &cancel).unwrap();
    let run = program
        .bind::<(), bool>("required_deque_random_math")
        .unwrap();
    let mut actor = program.runtime(Limits::default());
    assert!(actor.call(run, (), &cancel).unwrap());

    for (name, message) in [
        (
            "invalid_deque_cursor",
            "native call failed: VecDeque iterator invalidated by structural mutation",
        ),
        (
            "invalid_vec_swap",
            "native call failed: Vec index out of bounds",
        ),
    ] {
        let call = program.bind::<(), bool>(name).unwrap();
        let error = actor.call(call, (), &cancel).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn source_free_json_round_trips_an_explicit_conversion() {
    let cancel = CancellationToken::default();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(fixture(&cancel), &cancel).unwrap();
    let run = program.bind::<(), bool>("required_json").unwrap();
    assert!(
        program
            .runtime(Limits::default())
            .call(run, (), &cancel)
            .unwrap()
    );
}

#[test]
fn structurally_valid_library_binding_mismatch_is_rejected_on_load() {
    let cancel = CancellationToken::default();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let mut forged = fixture(&cancel).into_parts().program;
    let imports = forged
        .modules
        .iter()
        .flat_map(|module| &module.native_imports);
    let trim = imports
        .clone()
        .find(|import| import.instance.declaration.name() == Some("trim"))
        .unwrap();
    let replace = imports
        .filter(|import| import.instance.declaration.name() == Some("replace"))
        .find(|import| import.instance.declaration.parent() == trim.instance.declaration.parent())
        .unwrap();
    assert_eq!(trim.signature.params.len(), 1);
    assert_eq!(replace.signature.params.len(), 3);
    let declaration = trim.instance.declaration.clone();
    let original_binding = CallableImplementation::Native(trim.binding.clone());
    let replace_binding = replace.binding.clone();
    let replacement = CallableImplementation::Native(replace_binding.clone());

    // Preserve the exact trim callable and its signature. Make both executable
    // metadata and historical call evidence consistently ask for replace.
    for module in &mut forged.modules {
        for import in &mut module.native_imports {
            if import.instance.declaration == declaration {
                import.binding.clone_from(&replace_binding);
            }
        }
        if &module.identity != declaration.module() {
            continue;
        }
        let native = module
            .contract
            .native_declarations
            .iter_mut()
            .find(|native| native.declaration == declaration)
            .unwrap();
        assert_eq!(native.function.implementation, original_binding);
        native.function.implementation = replacement.clone();
        for named in &mut module.contract.named_declarations {
            if named.declaration == declaration
                && let NamedContract::Function(function) = &mut named.contract
            {
                function.implementation = replacement.clone();
            }
        }
        for item in &mut module.contract.public_items {
            if let PublicItem::InherentTable(table) = item {
                for method in &mut table.methods {
                    if method.implementation == original_binding {
                        method.implementation = replacement.clone();
                    }
                }
            }
        }
    }
    for body in &mut forged.update_evidence.bodies {
        for call in &mut body.requirement.calls {
            if let CallRequirement::Native(witness) = call
                && witness.import.instance.declaration == declaration
            {
                witness.import.binding.clone_from(&replace_binding);
            }
        }
    }
    project_evidence(&mut forged, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(forged, &cancel).unwrap();
    let forged_bytes = CompactArtifact::from_verified(verified, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (forged, source) = CompactArtifact::from_bytes(&forged_bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let error = engine
        .link(forged, &cancel)
        .err()
        .expect("forged Native binding");
    assert_eq!(
        error,
        LinkError::NativeImport {
            declaration,
            source: NativeLinkFault::Mismatch,
        }
    );
}
