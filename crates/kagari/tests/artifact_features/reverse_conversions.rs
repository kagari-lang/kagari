//! Source-enabled runs emit then decode. The independent consumer only reads producer bytes.
#[cfg(feature = "stdlib")]
use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    program::CompactModule,
    verify::{VerifiedCompactProgram, VerifyError},
    word::Operands,
};
use kagari_exec::{
    exec_types::{InterfaceTable, PublicItem, named::NamedContract},
    ids::FunctionRef,
};
use kagari_runtime::compact::{Engine, LinkError, NativeLinkFault};
#[cfg(feature = "stdlib")]
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::sync::OnceLock;
#[cfg(not(feature = "stdlib"))]
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[cfg(feature = "stdlib")]
fn fixture_bytes() -> Vec<u8> {
    let source = include_str!(
        "../fixtures/language/conversion_traits/reverse-conversions-call-the-destination-implementation.kgr"
    );
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let checked = session
        .analyze_source(SourceFile::new("reverse-conversions.kgr", source), &cancel)
        .and_then(|analysis| analysis.check(&cancel))
        .unwrap();
    export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap()
}

#[cfg(not(feature = "stdlib"))]
fn fixture_bytes() -> Vec<u8> {
    let path = env::var_os("KAGARI_CONVERSION_ARTIFACT").map_or_else(
        || {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/fixtures/reverse_conversions.kbc")
        },
        PathBuf::from,
    );
    fs::read(path).expect("emit reverse_conversions.kbc with regenerate_feature_artifact first")
}

fn artifact(cancel: &CancellationToken) -> CompactArtifact {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    CompactArtifact::from_bytes(BYTES.get_or_init(fixture_bytes), cancel).unwrap()
}

#[test]
fn decoded_reverse_conversions_execute_once_with_exact_payloads() {
    let cancel = CancellationToken::default();
    let artifact = artifact(&cancel);
    assert!(artifact.source_package().is_none());
    let (verified, _) = artifact.into_parts();
    // Application bytes do not supply an installation for their Native imports.
    let missing = Engine::default().link(artifact_program(&cancel), &cancel);
    assert!(matches!(
        missing,
        Err(LinkError::NativeImport {
            source: NativeLinkFault::Missing,
            ..
        })
    ));

    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let checked_scalars = program.bind::<(), i32>("checked_scalars").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
    assert_eq!(
        actor
            .call_with_cancel(checked_scalars, (), &cancel)
            .unwrap(),
        42
    );
}

fn artifact_program(cancel: &CancellationToken) -> VerifiedCompactProgram {
    artifact(cancel).into_parts().0
}

fn implementation(module: &CompactModule, interface: DefinitionId) -> &InterfaceTable {
    module.contract.public_items.iter().find_map(|item| match item {
        PublicItem::InterfaceTable(table) if matches!((table.trait_type).kind(), TyKind::Trait(t) if t.declaration == interface) => Some(table.as_ref()),
        _ => None,
    }).expect("missing ordinary conversion implementation")
}

fn callee(
    program: &VerifiedCompactProgram,
    caller: FunctionRef,
    expected: DefinitionId,
) -> FunctionRef {
    program
        .instructions(caller)
        .unwrap()
        .iter()
        .find_map(|op| {
            let Operands::CallDirect { target, .. } = op.operands else {
                return None;
            };
            let function = FunctionRef::new(target as usize);
            (program.function(function)?.identity.named_declaration()? == &expected)
                .then_some(function)
        })
        .unwrap_or_else(|| {
            let caller = &program.function(caller).unwrap().identity;
            panic!("{caller:?} does not call the selected method {expected:?}")
        })
}

fn interface(name: &str) -> DefinitionId {
    let owner = DefinitionId::root(Protocol::From.module().clone()).unwrap();
    owner.child(DefinitionKind::Trait, name, 0).unwrap()
}

#[test]
fn reverse_calls_select_the_core_blanket_then_the_user_method() {
    let program = artifact_program(&Default::default());
    let executable = program.program();
    let core = executable
        .modules
        .iter()
        .find(|m| m.identity == Protocol::From.module())
        .unwrap();
    let root = &executable.modules[executable.root.index()];
    let main = FunctionRef::new(
        executable
            .functions
            .iter()
            .position(|body| body.identity.named_declaration() == executable.exports.entry.as_ref())
            .unwrap(),
    );
    for (caller, reverse, reverse_method, forward, forward_method) in [
        ("convert", "Into", "into", "From", "from"),
        ("attempt", "TryInto", "try_into", "TryFrom", "try_from"),
    ] {
        let blanket = implementation(core, interface(reverse));
        let user = implementation(root, interface(forward));
        let method = |table: &InterfaceTable, name| {
            table
                .key
                .authored()
                .unwrap()
                .child(DefinitionKind::Method, name, 0)
                .unwrap()
        };
        let owner = DefinitionId::root(root.identity.clone()).unwrap();
        let caller = owner.child(DefinitionKind::Function, caller, 0).unwrap();
        let caller = callee(&program, main, caller);
        let body = callee(&program, caller, method(blanket, reverse_method));
        callee(&program, body, method(user, forward_method));
    }
}

#[test]
fn missing_or_replaced_try_into_evidence_is_not_supplied_by_try_from() {
    let cancel = CancellationToken::default();
    let product = artifact_program(&cancel);
    let program = product.program();
    let core = program
        .modules
        .iter()
        .position(|m| m.identity == Protocol::From.module())
        .unwrap();
    let id = implementation(&program.modules[core], interface("TryInto"))
        .key
        .authored()
        .unwrap()
        .clone();
    for missing in [true, false] {
        let mut changed = program.clone();
        let owner = &mut changed.modules[core];
        // Alter both descriptions of the header, leaving the user's forward impl untouched.
        let rewrite = |ty: &mut Ty| {
            let TyKind::Trait(mut t) = ty.kind().clone() else {
                panic!("trait header")
            };
            let error = t
                .declaration
                .child(DefinitionKind::AssociatedType, "Error", 0)
                .unwrap();
            let output = t.associated_types.get_mut(&error).unwrap();
            assert!(matches!((output).kind(), TyKind::Projection { .. }));
            *output = Ty::builtin(BuiltinType::Bool);
            *ty = Ty::interface(t);
        };
        owner.contract.public_items.retain_mut(|item| {
            if let PublicItem::InterfaceTable(t) = item
                && t.key.authored() == Some(&id)
            {
                if missing {
                    return false;
                }
                rewrite(&mut t.trait_type);
            }
            true
        });
        owner.contract.named_declarations.retain_mut(|item| {
            if item.declaration == id {
                if missing {
                    return false;
                }
                let NamedContract::Implementation(h) = &mut item.contract else {
                    panic!("impl header")
                };
                rewrite(h.trait_type.as_mut().unwrap());
            }
            true
        });
        let error = VerifiedCompactProgram::new(changed, &cancel).unwrap_err();
        let reason = if missing {
            "definition references"
        } else {
            "trait overrides"
        };
        assert_eq!(
            error,
            VerifyError::InvalidProduct(reason),
            "missing={missing}"
        );
    }
}
