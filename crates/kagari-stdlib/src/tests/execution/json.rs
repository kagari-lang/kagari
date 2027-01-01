use super::common::{compile_compact, verify_stripped_compact};
use crate::{
    authored_standard,
    portable::{self, InstallationOptions, JsonLimits},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
};
use kagari_runtime::{
    compact::{HostPackage, Program, RuntimeLimits, StringRoot},
    error::RuntimeErrorKind,
};

fn json_artifact(cancel: &CancellationToken) -> Vec<u8> {
    let (source, root) = authored_standard::capture(
        "json-contracts.kgr",
        include_str!("../../../tests/fixtures/json/contracts.kgr"),
        false,
    );
    let program = compile_compact(source, root, true, cancel);
    CompactArtifact::from_verified(program, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}

fn json_program(bytes: &[u8], json: JsonLimits, cancel: &CancellationToken) -> Program {
    let artifact = verify_stripped_compact(bytes, cancel);
    // Keep Host retention checks enabled even though the JSON bridge carries
    // only text and scalars and the resulting DOM contains no Host values.
    let identity = ModuleIdentity::single_file("json-test-host.kgr");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Ticket", 0)
        .unwrap();
    let provider = ExecutableModule {
        identity,
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: declaration.clone(),
            definition: TypeDef {
                name: "Ticket".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_fields: vec![],
    };
    let (engine, _) = HostPackage::install_with_providers(
        portable::installation(
            InstallationOptions {
                json,
                ..Default::default()
            },
            cancel,
        )
        .unwrap(),
        &[provider],
        cancel,
        |package| package.bind_type::<u32>(&declaration),
    )
    .unwrap();
    engine.link(artifact, cancel).unwrap()
}

#[test]
fn json_values_and_errors_follow_the_serde_dom_contract() {
    let cancel = CancellationToken::default();
    let program = json_program(&json_artifact(&cancel), JsonLimits::default(), &cancel);
    let mut actor = program.runtime(RuntimeLimits::default());
    for name in [
        "parse_grammar_and_location",
        "numeric_width_and_float_round_trip",
        "format_decoded_keys_and_escapes",
        "depth_and_shared_graph",
    ] {
        let call = program.bind::<(), bool>(name).unwrap();
        assert!(actor.call_with_cancel(call, (), &cancel).unwrap(), "{name}");
    }
}

#[test]
fn json_byte_quotas_belong_to_the_installation_not_the_artifact() {
    let cancel = CancellationToken::default();
    let bytes = json_artifact(&cancel);
    let default = json_program(&bytes, JsonLimits::default(), &cancel);
    let input_limited = json_program(
        &bytes,
        JsonLimits {
            max_input_bytes: Some(4),
            max_output_bytes: None,
        },
        &cancel,
    );
    let output_limited = json_program(
        &bytes,
        JsonLimits {
            max_input_bytes: None,
            max_output_bytes: Some(20),
        },
        &cancel,
    );

    for (program, input_limited, output_limited) in [
        (default, false, false),
        (input_limited, true, false),
        (output_limited, false, true),
    ] {
        let mut actor = program.runtime(RuntimeLimits::default());
        let input = program.bind::<(bool,), bool>("input_quota").unwrap();
        assert!(
            actor
                .call_with_cancel(input, (input_limited,), &cancel)
                .unwrap()
        );
        let output = program
            .bind::<(StringRoot, bool, bool, u64), bool>("output_size_counts_expanded_values")
            .unwrap();
        let leaf = actor.root_string_with_cancel("xxx", &cancel).unwrap();
        assert!(
            actor
                .call_with_cancel(output, (&leaf, false, false, 20), &cancel)
                .unwrap()
        );
        let escaped_len = if output_limited { 0 } else { 26 };
        assert!(
            actor
                .call_with_cancel(output, (&leaf, true, false, escaped_len), &cancel)
                .unwrap()
        );
        if output_limited {
            assert!(
                actor
                    .call_with_cancel(output, (&leaf, false, true, 0), &cancel)
                    .unwrap()
            );
            // The source fits, but staging even one extra copy would exhaust the heap.
            let mut small = program.runtime(RuntimeLimits {
                max_heap_bytes: 48 * 1024,
                ..RuntimeLimits::default()
            });
            let large = small
                .root_string_with_cancel(&"x".repeat(32 * 1024), &cancel)
                .unwrap();
            assert!(
                small
                    .call_with_cancel(output, (&large, false, false, 0), &cancel)
                    .unwrap()
            );
        } else if !input_limited {
            let parse = program
                .bind::<(StringRoot,), bool>("parse_request")
                .unwrap();
            let text = actor
                .root_string_with_cancel(&(" ".repeat(1 << 20) + "null"), &cancel)
                .unwrap();
            assert!(actor.call_with_cancel(parse, (&text,), &cancel).unwrap());
            let large = actor
                .root_string_with_cancel(&"x".repeat(524_281), &cancel)
                .unwrap();
            assert!(
                actor
                    .call_with_cancel(output, (&large, true, false, (1 << 20) + 6), &cancel)
                    .unwrap()
            );
        }
    }
}

#[test]
fn projection_preserves_actor_quota_failure_and_releases_partial_roots() {
    let cancel = CancellationToken::default();
    let program = json_program(&json_artifact(&cancel), JsonLimits::default(), &cancel);
    let parse = program
        .bind::<(StringRoot,), bool>("parse_request")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 12 * 1024,
        ..RuntimeLimits::default()
    });
    let input = format!("[{}0]", "0,".repeat(2047));
    let text = actor.root_string_with_cancel(&input, &cancel).unwrap();
    let error = actor
        .call_with_cancel(parse, (&text,), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    drop(text);

    let valid_input = " ".repeat(8 * 1024) + "null";
    let valid = actor
        .root_string_with_cancel(&valid_input, &cancel)
        .unwrap();
    assert!(actor.call_with_cancel(parse, (&valid,), &cancel).unwrap());
}
