//! Stripped Std product and engine installation, built in a frontend-free consumer.
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::CompactArtifact,
    evidence::project_evidence,
    program::{CompactFunction, CompactTarget},
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::{PublicItem, named::NamedContract, trait_contract},
    ids::FunctionRef,
    updates::CallRequirement,
};
use kagari_runtime::{
    compact::{LinkError, NativeLinkFault, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_stdlib::portable;
use std::{env, fs, slice};

fn fixture(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let path = env::var_os("KAGARI_STANDARD_METHODS_ARTIFACT")
        .expect("run scripts/check_features.py --standard-only to emit the Std artifact");
    let bytes = fs::read(path).expect("read the freshly emitted Std artifact");
    let artifact = CompactArtifact::from_bytes(&bytes, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact.into_parts().0
}

fn assert_vec_script_routes(verified: &VerifiedCompactProgram, cancel: &CancellationToken) {
    let program = verified.program();
    let owner = ModuleIdentity::new("kagari-std", ["collections"]).unwrap();
    let collections = program
        .modules
        .iter()
        .find(|m| m.identity == owner)
        .unwrap();
    let vec_owner = ModuleIdentity::new("kagari-std", ["collections", "sequence", "vec"]).unwrap();
    let implementation = program
        .modules
        .iter()
        .find(|m| m.identity == vec_owner)
        .unwrap();
    let index = program
        .functions
        .iter()
        .position(|f| {
            f.identity.module() == &program.modules[program.root.index()].identity
                && f.identity.declaration.name() == Some("required_vec")
        })
        .unwrap();
    let caller = FunctionRef::new(index);
    let code = verified.instructions(caller).unwrap();
    let body = program
        .update_evidence
        .bodies
        .iter()
        .find(|body| body.requirement.origin == program.functions[index].identity)
        .unwrap();
    let calls = &body.requirement.calls;
    let direct = |name| {
        let target = code
            .iter()
            .find_map(|op| {
                let Operands::CallDirect { target, .. } = op.operands else {
                    return None;
                };
                let function = &program.functions[target as usize];
                let id = &function.identity;
                (op.opcode == Opcode::CallDirect
                    && id.module() == &vec_owner
                    && id.declaration.name() == Some(name))
                .then_some(function)
            })
            .unwrap_or_else(|| panic!("missing direct Script Vec::{name} call"));
        assert!(calls.contains(&CallRequirement::Direct(target.identity.clone())));
        target
    };
    let opened = direct("iter");
    let pulled = direct("next");
    assert_eq!(pulled.signature.params.as_slice(), slice::from_ref(&opened.signature.result));
    let get = direct("get");
    let push = direct("push");
    let receiver = &direct("new").signature.result;
    assert_eq!(
        get.identity.declaration.parent(),
        push.identity.declaration.parent()
    );
    assert_eq!(&get.signature.params[0], receiver);
    assert_eq!(&push.signature.params[0], receiver);
    assert_eq!(&push.signature.result, receiver);

    // Resolve the actual CallInterface slot against the applied Vec table.
    // A same-named member of another collection is not evidence for this route.
    let dynamic = |interface, name| -> (&CompactFunction, ResultSlot) {
        let (call, result, signature) = code
            .iter()
            .find_map(|op| {
                let Operands::CallInterface {
                    contract, result, ..
                } = op.operands
                else {
                    return None;
                };
                let call = verified.interface_call(caller, contract)?;
                let id = &call.interface.declaration;
                if id.name() != Some(interface) {
                    return None;
                }
                let abi = trait_contract(
                    &owner,
                    &collections.contract.public_items,
                    &collections.contract.trait_contracts,
                    id,
                )?;
                (abi.methods[call.method_slot as usize].signature.name == name)
                    .then(|| (call, result, call.signature(abi, cancel).unwrap()))
            })
            .unwrap_or_else(|| panic!("missing {interface}::{name} dispatch"));
        assert!(
            calls
                .iter()
                .any(|edge| matches!(edge, CallRequirement::Interface(c) if c.as_ref() == call))
        );
        let table = implementation
            .vtables
            .iter()
            .find(|table| {
                let app = &table.application;
                implementation.contract.public_items.iter().any(|item| {
                    let PublicItem::InterfaceTable(template) = item else {
                        return false;
                    };
                    template.key == app.key
                        && template
                            .instantiate(&app.arguments, &[])
                            .is_some_and(|applied| {
                                &applied.for_type == receiver
                                    && applied.trait_type == signature.params[0]
                            })
                })
            })
            .unwrap_or_else(|| panic!("missing Vec table for {interface}"));
        let CompactTarget::Function(target) = table.targets[call.method_slot as usize] else {
            panic!("expected Script target for {interface}::{name}");
        };
        let function = verified.function(target).unwrap();
        assert_eq!(function.identity.declaration.name(), Some(name));
        assert_eq!(
            function.identity.declaration.parent(),
            table.application.key.authored()
        );
        assert_eq!(function.identity.arguments, table.application.arguments);
        assert_eq!(&function.signature.params[0], receiver);
        assert_eq!(function.signature.result, signature.result);
        (function, result)
    };
    let (list_get, get_result) = dynamic("List", "get");
    assert_ne!(get.identity.declaration, list_get.identity.declaration);
    assert_eq!(get.signature, list_get.signature);
    assert!(matches!(get_result, ResultSlot::Ref(_)));
    let (list_push, push_result) = dynamic("MutableList", "push");
    assert_ne!(push.identity.declaration, list_push.identity.declaration);
    assert_eq!(push.signature.params, list_push.signature.params);
    assert_ne!(push.signature.result, list_push.signature.result);
    assert_eq!(push_result, ResultSlot::Unit);
}

#[test]
fn source_free_native_bindings_execute_and_release_scopes() {
    let cancel = CancellationToken::default();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let verified = fixture(&cancel);
    assert_vec_script_routes(&verified, &cancel);
    let program = engine.link(verified, &cancel).unwrap();
    let methods = program.bind::<(), i32>("required_methods").unwrap();
    let vector = program.bind::<(), i32>("required_vec").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8 * 1024,
        ..RuntimeLimits::default()
    });
    // String, array and Vec allocations share this heap budget. Leaked roots,
    // retained cursors or unrefunded sort scratch would exhaust it across calls.
    for _ in 0..128 {
        assert_eq!(actor.call_with_cancel(methods, (), &cancel).unwrap(), 42);
        assert_eq!(actor.call_with_cancel(vector, (), &cancel).unwrap(), 42);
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
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8 * 1024,
        ..RuntimeLimits::default()
    });
    for _ in 0..128 {
        assert!(actor.call_with_cancel(sorting, (), &cancel).unwrap());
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
    let mut actor = program.runtime(RuntimeLimits::default());
    assert_eq!(
        actor.call_with_cancel(collections, (), &cancel).unwrap(),
        4313
    );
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
    let mut actor = program.runtime(RuntimeLimits::default());
    assert!(actor.call_with_cancel(run, (), &cancel).unwrap());

    for (name, message) in [
        (
            "invalid_deque_cursor",
            "native call failed: collection changed during iteration",
        ),
        (
            "invalid_vec_swap",
            "native call failed: collection index out of bounds",
        ),
    ] {
        let call = program.bind::<(), bool>(name).unwrap();
        let error = actor.call_with_cancel(call, (), &cancel).unwrap_err();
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
            .runtime(RuntimeLimits::default())
            .call_with_cancel(run, (), &cancel)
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
    let string = ModuleIdentity::new("kagari-alloc", ["string"]).unwrap();
    let method = |name| {
        imports
            .clone()
            .find(|import| {
                import.instance.module() == &string
                    && import.instance.declaration.name() == Some(name)
            })
            .unwrap()
    };
    let trim = method("trim");
    let trim_start = method("trim_start");
    assert_eq!(
        trim.instance.declaration.parent(),
        trim_start.instance.declaration.parent()
    );
    assert_eq!(trim.signature.params.len(), 1);
    assert_eq!(trim.signature, trim_start.signature);
    assert_ne!(trim.binding, trim_start.binding);
    let declaration = trim.instance.declaration.clone();
    let original_binding = CallableImplementation::Native(trim.binding.clone());
    let wrong_binding = trim_start.binding.clone();
    let replacement = CallableImplementation::Native(wrong_binding.clone());

    // Keep trim's declaration and identical Rust signature. Only the binding
    // identity differs, consistently across executable and historical evidence.
    for module in &mut forged.modules {
        for import in &mut module.native_imports {
            if import.instance.declaration == declaration {
                import.binding.clone_from(&wrong_binding);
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
                witness.import.binding.clone_from(&wrong_binding);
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
