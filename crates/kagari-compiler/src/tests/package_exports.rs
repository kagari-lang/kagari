//! Public-path evidence survives source-free KBC loading.

use crate::source::program::lower_program_with_demands;
use crate::tests::{
    common::{compact_from_mir, compilation_with, source_free_compact},
    provider,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{
        ConstantOperand,
        contract::{ExportTarget, ServiceRole, Shape},
    },
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
        native::NativeStorageLayout,
    },
    exec_types::PublicItem,
    exports::{ExportNamespace, TypeExport},
    ids::FunctionRef,
};
use kagari_mir::{
    program::{ProgramErrorKind, VerifiedMirProgram, records::MirProgram, verify_program},
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_sema::db::SemanticDb;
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
    provider::document(
        &mut sources,
        "exports-provider.kgr",
        &owner,
        include_str!("../../tests/fixtures/package-exports-provider.kgr"),
    );
    let source = provider::with_dependency(sources.snapshot(), &application, "host", &owner);
    let mut analysis = SemanticDb::default();
    let declaration = DefinitionId::root(owner.clone()).unwrap();
    let token = declaration
        .child(DefinitionKind::HostType, "Token", 0)
        .unwrap();
    let schema = TypeDeclaration {
        declaration: token,
        definition: TypeDef {
            name: "Token".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::Opaque,
                reflection: HostReflectionPolicy::Hidden,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    };
    let evidence = [ExecutableModule {
        identity: owner,
        native_declarations: vec![],
        native_storage: vec![TypeDeclaration {
            declaration: declaration
                .child(DefinitionKind::NativeType, "Payload", 0)
                .unwrap(),
            definition: TypeDef {
                name: "Payload".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![schema],
        host_fields: vec![],
    }];
    let checked = analysis
        .snapshot(source, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let admitted = compilation_with(&checked, &evidence);
    lower_program_with_demands(&admitted, &Default::default(), None).unwrap()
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
    let mir = compiled();
    let verified = source_free_compact(&mir, &Default::default());
    let program = verified.program();
    let root = &program.modules[program.root.index()].identity;
    let exports = mir.exports();
    assert_type_exports(&exports.namespaces[root]);
    let public = &program.modules[program.root.index()].exports;
    let lookup = |path: &str| {
        let mut owner = program.root;
        let mut parts = path.split("::").peekable();
        while let Some(part) = parts.next() {
            let leaf = parts.peek().is_none();
            let target = program.modules[owner.index()].exports.iter().find(|e| {
                e.name == part
                    && matches!(
                        (&e.target, leaf),
                        (ExportTarget::Function(_), true) | (ExportTarget::Module(_), false)
                    )
            })?;
            match target.target {
                ExportTarget::Module(id) => owner = id,
                ExportTarget::Function(id) => return Some(id),
                _ => return None,
            }
        }
        None
    };
    let hidden = program
        .modules
        .iter()
        .find(|module| module.identity.path_eq(&["hidden"]))
        .unwrap();
    for name in ["User", "Packet"] {
        assert!(
            hidden
                .layouts
                .iter()
                .any(|l| l.declaration().unwrap().name() == Some(name))
        );
    }
    assert!(
        hidden
            .interfaces
            .iter()
            .any(|v| v.interface.declaration.name() == Some("Marker"))
    );
    assert!(!exports.namespaces.contains_key(&hidden.identity));
    // A public value alias must keep the original pool or cell, including
    // when the namespace containing its definition has no public path.
    for (alias, original) in [("MAX", "LIMIT"), ("START", "SEED")] {
        let target = &public.iter().find(|e| e.name == alias).expect(alias).target;
        assert_eq!(
            target,
            &hidden
                .exports
                .iter()
                .find(|e| e.name == original)
                .unwrap()
                .target
        );
        match target {
            ExportTarget::Constant(row) if alias == "MAX" => {
                assert_eq!(
                    hidden.constants[row.index as usize].value,
                    ConstantOperand::I32(42)
                );
            }
            ExportTarget::Static(row) if alias == "START" => {
                assert_eq!(hidden.statics[row.index as usize].contract.name, "SEED");
            }
            _ => panic!("wrong export for {alias}"),
        }
    }
    let opaque = program
        .modules
        .iter()
        .find(|module| module.identity.package().as_str() == "host")
        .unwrap();
    assert!(opaque.layouts.iter().any(|l| matches!(
        &l.shape,
        Shape::Service {
            role: ServiceRole::Host,
            ..
        }
    ) && l.declaration().unwrap().name() == Some("Token")));
    for (path, name) in [
        ("damage", "calculate"),
        ("again::again::damage", "calculate"),
        ("api", "api"),
        ("api::tick", "tick"),
        ("wrapper", "wrapper"),
    ] {
        let id = exports.function(root, path).unwrap();
        let bodies = program
            .functions
            .iter()
            .enumerate()
            .filter(|(_, body)| {
                body.identity.declaration == id && body.identity.arguments.is_empty()
            })
            .collect::<Vec<_>>();
        let [(index, body)] = bodies.as_slice() else {
            panic!("expected one concrete callable body for {path}");
        };
        assert_eq!(body.identity.declaration.name(), Some(name));
        assert_eq!(lookup(path), Some(FunctionRef::new(*index)));
        let owner = verified.owner_module(FunctionRef::new(*index)).unwrap();
        assert_eq!(&program.modules[owner.index()].identity, id.module());
    }
    assert!(
        public
            .iter()
            .all(|e| e.name != "unused" && e.name != "unused_alias")
    );
    let instantiated = lookup("generic").unwrap();
    assert_eq!(
        program.functions[instantiated.index()].identity.arguments,
        [Ty::builtin(BuiltinType::I32)]
    );
    for name in ["generic", "unused"] {
        let declaration = exports.function(root, name).unwrap();
        assert_eq!(declaration.name().unwrap(), name);
        assert!(
            !program
                .functions
                .iter()
                .any(|body| body.identity.declaration == declaration
                    && body.identity.arguments.is_empty()),
            "a declaration export must not fabricate a concrete callable slot"
        );
    }
    assert_eq!(
        exports.function(root, "unused_alias"),
        exports.function(root, "unused")
    );
    for private in [
        "main",
        "hidden::calculate",
        "secret",
        "private_generic",
        "::damage",
        "damage::",
    ] {
        assert_eq!(exports.function(root, private), None, "{private}");
        assert_eq!(lookup(private), None);
    }
    assert_eq!(
        exports.function(root, &format!("{}damage", "again::".repeat(64))),
        None
    );
    let entry = &program.functions[program.entry.unwrap().index()]
        .identity
        .declaration;
    assert_eq!(entry.module(), root);
    assert_eq!(entry.name(), Some("main"));
    assert!(
        program
            .functions
            .iter()
            .any(|body| &body.identity.declaration == entry)
    );
}

#[test]
fn executable_export_validation_rejects_forged_authority_and_dangling_graphs() {
    let program = compiled();

    let bytecode = compact_from_mir(&program);
    VerifiedCompactProgram::new(bytecode.clone(), &Default::default()).unwrap();
    let raw = program.into_unverified(&Default::default()).unwrap();
    // The root selects a compatible zero-argument entry independently of spelling.
    let wrapper = function(&raw, &[], "wrapper");
    let mut redirected = raw.clone();
    redirected.exports.entry = Some(wrapper.clone());
    let mut product = bytecode.clone();
    product.entry = Some(FunctionRef::new(
        product
            .functions
            .iter()
            .position(|b| b.identity.declaration == wrapper)
            .unwrap(),
    ));
    verify_program(redirected, &Default::default()).unwrap();
    VerifiedCompactProgram::new(product, &Default::default()).unwrap();
    // A script export must name an existing public callable. An explicit
    // private entry is executable, but its role grants no export rights.
    for id in [
        bytecode.entry.unwrap(),
        FunctionRef::new(bytecode.functions.len()),
    ] {
        let mut candidate = bytecode.clone();
        let root = &mut candidate.modules[bytecode.root.index()];
        root.exports
            .iter_mut()
            .find(|e| e.name == "wrapper")
            .unwrap()
            .target = ExportTarget::Function(id);
        assert!(matches!(
            VerifiedCompactProgram::new(candidate, &Default::default()),
            Err(VerifyError::InvalidProduct { .. })
        ));
    }
    for corruption in 0..9 {
        let mut forged = raw.clone();
        let hidden = function(&forged, &["hidden"], "secret");
        let foreign_main = function(&forged, &["hidden"], "main");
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
                forged.exports.entry = forged.exports.function(&forged.root, "unused");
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
            _ => unreachable!(),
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
