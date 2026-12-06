//! Public-path evidence survives source-free MIR/KBC decoding.

use crate::tests::{common::compilation_with, provider};
use crate::{bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::KbcArtifact, program::verify_program as verify_bytecode,
    verifier::BytecodeVerificationError,
};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
    },
    exec_types::PublicItem,
    exports::{ExportNamespace, TypeExport},
};
use kagari_mir::{
    codec::{decode_program, encode_program},
    program::{ProgramErrorKind, VerifiedMirProgram, records::MirProgram, verify_program},
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_runtime::native::{
    installation::{
        NativeInstallation,
        source::{HostRegistrations, NativeStorageRegistrations, SourceRegistrations},
    },
    storage::NativeStorage,
};
use kagari_sema::analysis::AnalysisDatabase;
use kagari_source::source_database::SourceDatabase;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn compiled() -> VerifiedMirProgram {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let application = ModuleIdentity::root("app");
    let owner = ModuleIdentity::new("host", ["api"]).unwrap();
    let root = provider::document(
        &mut sources,
        "exports.kgr",
        &application,
        include_str!("../../tests/fixtures/package-exports.kgr"),
    );
    let api = provider::document(
        &mut sources,
        "exports-provider.kgr",
        &owner,
        include_str!("../../tests/fixtures/package-exports-provider.kgr"),
    );
    let source = provider::with_dependency(sources.snapshot(), &application, "host", &owner);
    let mut analysis = AnalysisDatabase::default();
    let signatures = analysis.signatures(source.clone(), &cancel).unwrap();
    let catalog = provider::catalog(&signatures, [api]);
    let token = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Token", 0)
        .unwrap();
    let schema = TypeDeclaration {
        declaration: token,
        definition: TypeDef {
            name: "Token".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::Opaque,
                reflection: HostReflectionPolicy::Hidden,
                path_access: PathAccess::None,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    };
    let payload = catalog.checked_named_type(&owner, "Payload").unwrap();
    let installation = NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        [],
        SourceRegistrations {
            host: HostRegistrations {
                types: vec![schema],
                paths: vec![],
            },
            storage: NativeStorageRegistrations {
                types: vec![(payload, NativeStorage::data::<i32>())],
            },
        },
        &cancel,
    )
    .unwrap();
    let checked = analysis
        .snapshot(source, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let admitted = compilation_with(&checked, installation.executable_modules());
    lower_program_to_mir(&admitted, &Default::default()).unwrap()
}

fn function(program: &MirProgram, module: &[&str], name: &str) -> DefinitionId {
    program
        .modules
        .iter()
        .find(|owner| {
            owner.identity.package() == program.root.package() && owner.identity.path_eq(module)
        })
        .unwrap()
        .functions
        .iter()
        .find(|function| function.name == name)
        .unwrap()
        .instance
        .declaration
        .clone()
}

fn assert_type_exports(namespace: &ExportNamespace) {
    let TypeExport::Declaration(model) = &namespace.types["Model"] else {
        panic!("public struct declaration")
    };
    let TypeExport::Closed(alias) = &namespace.types["Alias"] else {
        panic!("closed struct alias")
    };
    let TyKind::Struct(alias) = alias.kind() else {
        panic!("closed struct alias")
    };
    assert_eq!(*model, alias.declaration);
    assert!(alias.arguments.is_empty());

    assert!(model.module().path_eq(&["hidden"]));
    assert_eq!(model.name().unwrap(), "User");
    let TypeExport::Closed(cell) = &namespace.types["IntCell"] else {
        panic!("unused closed generic struct alias")
    };
    let TyKind::Struct(cell) = cell.kind() else {
        panic!("unused closed generic struct alias")
    };
    assert_eq!(cell.arguments, [Ty::builtin(BuiltinType::I32)]);
    let declaration = &cell.declaration;
    assert!(declaration.module().path_eq(&["hidden"]));
    assert_eq!(declaration.name().unwrap(), "Cell");
    let TypeExport::Declaration(packet) = &namespace.types["Packet"] else {
        panic!("unused public enum")
    };
    let TypeExport::Closed(message) = &namespace.types["Message"] else {
        panic!("closed enum alias")
    };
    let TyKind::Enum(message) = message.kind() else {
        panic!("closed enum alias")
    };
    assert_eq!(*packet, message.declaration);
    assert_eq!(message.arguments, [Ty::builtin(BuiltinType::I32)]);
    let TypeExport::Declaration(marker) = &namespace.types["Marker"] else {
        panic!("unused public trait")
    };
    let TypeExport::Closed(interface) = &namespace.types["Interface"] else {
        panic!("closed interface alias")
    };
    let TyKind::Trait(interface) = interface.kind() else {
        panic!("closed interface alias")
    };
    assert_eq!(*marker, interface.declaration);
    let TypeExport::Declaration(token) = &namespace.types["Token"] else {
        panic!("unused Host declaration")
    };
    assert_eq!(
        namespace.types["Handle"],
        TypeExport::Closed(Ty::host(token.clone()))
    );
    let TypeExport::Declaration(payload) = &namespace.types["Payload"] else {
        panic!("unused Native declaration")
    };
    let TypeExport::Closed(value) = &namespace.types["Value"] else {
        panic!("closed Native alias")
    };
    let TyKind::NativeObject(value) = value.kind() else {
        panic!("closed Native alias")
    };
    assert_eq!(*payload, value.declaration);
    assert!(value.arguments.is_empty());
    for (id, name, kind) in [
        (token, "Token", DefinitionKind::HostType),
        (payload, "Payload", DefinitionKind::NativeType),
    ] {
        let view = id;
        assert_eq!(view.module().package().as_str(), "host");
        assert!(view.module().path_eq(&["api"]));
        assert_eq!(view.depth(), 1);
        let part = view.segments().last().copied().unwrap();
        assert_eq!((part.kind, part.name, part.occurrence), (kind, name, 0));
    }
    assert_eq!(
        namespace.types["Count"],
        TypeExport::Closed(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        namespace.types["Pair"],
        TypeExport::Closed(Ty::tuple(vec![
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::Bool)
        ]))
    );
    assert_eq!(
        namespace.types["Erased"],
        TypeExport::OpenAlias { arity: 1 }
    );
    assert!(!namespace.modules.contains_key("hidden"));
}

#[test]
fn source_free_exports_preserve_aliases_cycles_and_separate_entry() {
    let program = compiled();
    let bytes = encode_program(&program, &Default::default()).unwrap();
    let decoded = decode_program(&bytes, &Default::default()).unwrap();
    assert_eq!(
        bytes,
        encode_program(&decoded, &Default::default()).unwrap()
    );
    let editable = decoded.into_unverified();
    let root = &editable.root;
    assert_type_exports(&editable.exports.namespaces[root]);
    let hidden = editable
        .modules
        .iter()
        .find(|module| module.identity.path_eq(&["hidden"]))
        .unwrap();
    for name in ["User", "Packet", "Marker"] {
        assert!(
            hidden
                .abi
                .public_items
                .iter()
                .any(|item| item.name() == name)
        );
    }
    assert!(!editable.exports.namespaces.contains_key(&hidden.identity));
    let damage = function(&editable, &["hidden"], "calculate");
    assert_eq!(
        editable.exports.function(root, "damage"),
        Some(damage.clone())
    );
    assert_eq!(
        editable.exports.function(root, "again::again::damage"),
        Some(damage)
    );
    assert_eq!(
        editable.exports.function(root, "api"),
        Some(function(&editable, &[], "api"))
    );
    assert_eq!(
        editable.exports.function(root, "api::tick"),
        Some(function(&editable, &["api"], "tick"))
    );
    assert_eq!(
        editable.exports.function(root, "wrapper"),
        Some(function(&editable, &[], "wrapper"))
    );
    assert_eq!(
        editable.exports.entry,
        Some(function(&editable, &[], "main"))
    );
    for private in [
        "main",
        "hidden::calculate",
        "secret",
        "private_generic",
        "::damage",
        "damage::",
    ] {
        assert_eq!(editable.exports.function(root, private), None, "{private}");
    }
    assert_eq!(
        editable
            .exports
            .function(root, &format!("{}damage", "again::".repeat(64))),
        None
    );
    let mir = verify_program(editable, &Default::default()).unwrap();
    let bytecode = lower_program_to_bytecode(&mir, &Default::default())
        .map(|program| program.into_unverified())
        .unwrap();
    let artifact =
        KbcArtifact::from_program(bytecode, Default::default(), &Default::default()).unwrap();
    let bytes = artifact.to_bytes().unwrap();
    let artifact = KbcArtifact::from_bytes(&bytes).unwrap();
    assert_eq!(bytes, artifact.to_bytes().unwrap());
    let verified = artifact
        .into_verified(&Default::default(), &Default::default())
        .unwrap()
        .into_bytecode();
    let program = verified.program();
    let root = &program.modules[program.root.index()].identity;
    assert_type_exports(&program.exports.namespaces[root]);
    let hidden = program
        .modules
        .iter()
        .find(|module| module.identity.path_eq(&["hidden"]))
        .unwrap();
    for name in ["User", "Packet", "Marker"] {
        assert!(hidden.public_items.iter().any(|item| item.name() == name));
    }
    assert!(!program.exports.namespaces.contains_key(&hidden.identity));
    let opaque = program
        .modules
        .iter()
        .find(|module| module.identity.package().as_str() == "host")
        .unwrap();
    assert!(opaque.public_items.iter().any(|item| matches!(item, PublicItem::Type(ty) if ty.name == "Token" && matches!(ty.kind, TypeDefKind::Host(_)))));
    for (path, name) in [
        ("damage", "calculate"),
        ("again::damage", "calculate"),
        ("api", "api"),
        ("api::tick", "tick"),
        ("wrapper", "wrapper"),
    ] {
        let id = program.exports.function(root, path).unwrap();
        let target = verified.export_targets()[&id];
        let body = &program.modules[target.module.index()].functions[target.function.index()];
        assert_eq!(body.name, name);
        assert_eq!(body.identity.as_ref().unwrap().declaration, id);
        assert!(body.identity.as_ref().unwrap().arguments.is_empty());
    }
    for name in ["generic", "unused"] {
        let declaration = program.exports.function(root, name).unwrap();
        assert_eq!(declaration.name().unwrap(), name);
        assert!(
            !verified.export_targets().contains_key(&declaration),
            "a declaration export must not fabricate a concrete callable slot"
        );
    }
    assert_eq!(
        program.exports.function(root, "unused_alias"),
        program.exports.function(root, "unused")
    );
    assert!(program.exports.function(root, "private_generic").is_none());
    assert!(program.exports.function(root, "main").is_none());
    let entry = verified.export_targets()[program.exports.entry.as_ref().unwrap()];
    assert_eq!(entry.module, program.root);
    assert_eq!(
        program.modules[entry.module.index()].functions[entry.function.index()].name,
        "main"
    );
}

#[test]
fn executable_export_validation_rejects_forged_authority_and_dangling_graphs() {
    let program = compiled();
    let bytes = encode_program(&program, &Default::default()).unwrap();
    let bytecode = lower_program_to_bytecode(&program, &Default::default())
        .map(|program| program.into_unverified())
        .unwrap();
    verify_bytecode(&bytecode, &Default::default()).unwrap();
    let raw = decode_program(&bytes, &Default::default())
        .unwrap()
        .into_unverified();
    for corruption in 0..10 {
        let mut forged = raw.clone();
        let hidden = function(&forged, &["hidden"], "secret");
        let foreign_main = function(&forged, &["hidden"], "main");
        let wrapper = function(&forged, &[], "wrapper");
        match corruption {
            0 => {
                forged
                    .exports
                    .namespaces
                    .get_mut(&forged.root)
                    .unwrap()
                    .functions
                    .insert("stolen".into(), hidden);
            }
            1 => {
                forged.exports.entry = Some(foreign_main);
            }
            2 => {
                forged.exports.entry = Some(wrapper);
            }
            3 => {
                forged
                    .exports
                    .namespaces
                    .get_mut(&forged.root)
                    .unwrap()
                    .modules
                    .insert("missing".into(), ModuleIdentity::single_file("missing"));
            }
            4 => {
                forged.exports.namespaces.insert(
                    ModuleIdentity::single_file("unreachable"),
                    ExportNamespace::default(),
                );
            }
            5 => {
                let absent = DefinitionId::root(forged.root.clone())
                    .unwrap()
                    .child(DefinitionKind::Function, "absent", 0)
                    .unwrap();
                forged
                    .exports
                    .namespaces
                    .get_mut(&forged.root)
                    .unwrap()
                    .functions
                    .insert("absent".into(), absent);
            }
            6 => {
                let module = forged
                    .modules
                    .iter_mut()
                    .find(|module| module.identity.path_eq(&["hidden"]))
                    .unwrap();
                let item = module
                    .abi
                    .public_items
                    .iter_mut()
                    .find_map(|item| match item {
                        PublicItem::Function(function)
                            if function.signature.name == "calculate" =>
                        {
                            Some(&mut function.signature)
                        }
                        _ => None,
                    })
                    .unwrap();
                item.return_type = Ty::builtin(BuiltinType::Bool);
            }
            7 => {
                forged
                    .modules
                    .iter_mut()
                    .find(|module| module.identity == forged.root)
                    .unwrap()
                    .functions
                    .iter_mut()
                    .find(|function| function.name == "main")
                    .unwrap()
                    .semantic
                    .result = None;
            }
            8 => {
                let private = DefinitionId::root(forged.root.clone())
                    .unwrap()
                    .child(DefinitionKind::Function, "private_generic", 0)
                    .unwrap();
                forged
                    .exports
                    .namespaces
                    .get_mut(&forged.root)
                    .unwrap()
                    .functions
                    .insert("stolen_generic".into(), private);
            }
            9 => {
                forged.exports.entry = forged.exports.function(&forged.root, "unused");
            }
            _ => unreachable!(),
        }
        let mut forged_bytecode = bytecode.clone();
        forged_bytecode.exports = forged.exports.clone();
        if corruption == 6 {
            let module = forged_bytecode
                .modules
                .iter_mut()
                .find(|module| module.identity.path_eq(&["hidden"]))
                .unwrap();
            let item = module
                .public_items
                .iter_mut()
                .find_map(|item| match item {
                    PublicItem::Function(function) if function.signature.name == "calculate" => {
                        Some(&mut function.signature)
                    }
                    _ => None,
                })
                .unwrap();
            item.return_type = Ty::builtin(BuiltinType::Bool);
        }
        if corruption == 7 {
            forged_bytecode.modules[forged_bytecode.root.index()]
                .functions
                .iter_mut()
                .find(|function| function.name == "main")
                .unwrap()
                .metadata
                .semantic
                .result = None;
        }
        let error = verify_bytecode(&forged_bytecode, &Default::default()).unwrap_err();
        if corruption == 6 {
            // The named inventory now rejects disagreement with public ABI before
            // executable flow or export binding can confer callable authority.
            assert_eq!(error, BytecodeVerificationError::InvalidPublicAbi);
        } else if corruption == 7 {
            // Missing executable result metadata is rejected before export binding.
            assert!(
                matches!(
                    error,
                    BytecodeVerificationError::InvalidOperation {
                        reason: "invalid collection access flow",
                        ..
                    }
                ),
                "bytecode corruption {corruption}: {error:?}"
            );
        } else {
            assert_eq!(
                error,
                BytecodeVerificationError::InvalidProgramExports,
                "bytecode corruption {corruption}"
            );
        }
        let error = verify_program(forged, &Default::default()).unwrap_err();
        let expected = match corruption {
            6 => matches!(
                error.kind,
                ProgramErrorKind::Verification(MirVerificationError {
                    kind: MirVerificationErrorKind::InvalidPublicAbi,
                    ..
                })
            ),
            7 => matches!(
                error.kind,
                ProgramErrorKind::Verification(MirVerificationError {
                    kind: MirVerificationErrorKind::InvalidParameterLayout,
                    ..
                })
            ),
            _ => matches!(error.kind, ProgramErrorKind::InvalidExports),
        };
        assert!(expected, "MIR corruption {corruption}: {error:?}");
    }
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        verify_program(raw, &cancel).unwrap_err().kind,
        ProgramErrorKind::Cancelled
    ));
}
