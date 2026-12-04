//! MIR export admission is independent of bytecode and source compilation.

use crate::{
    codec::{decode_program, encode_program},
    function::MirModule,
    program::{ProgramErrorKind, records::MirProgram, verify_program},
    verify::MirVerificationErrorKind,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_contract::{
    exports::{ExportNamespace, ProgramExports, TypeExport},
    layout::StructLayout,
    types::PublicItem,
};
use kagari_types::{
    declaration::{TraitDef, TypeDeclaration, TypeDef, TypeDefKind},
    ty::{GenericParam, NominalTy, Ty},
};

fn empty_module(identity: ModuleIdentity) -> MirModule {
    MirModule {
        native_targets: vec![],
        interface_instances: vec![],
        external_types: vec![],
        dependencies: vec![],
        structures: vec![],
        enumerations: vec![],
        identity,
        source_name: String::new(),
        module_slots: vec![],
        abi: Default::default(),
        functions: vec![],
    }
}

#[test]
fn type_exports_mir_codec_retains_authority_and_rejects_layout_free_forgery() {
    let identity = ModuleIdentity::single_file("types.kgr");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let id = root.child(DefinitionKind::Struct, "Record", 0).unwrap();
    let mut program = MirProgram {
        update_evidence: crate::program::updates::empty(),
        root: identity.clone(),
        exports: ProgramExports {
            namespaces: [(
                identity.clone(),
                ExportNamespace {
                    types: [(
                        "Alias".into(),
                        TypeExport::Closed(Ty::Struct(NominalTy {
                            declaration: id.clone(),
                            arguments: vec![],
                            associated_types: Default::default(),
                        })),
                    )]
                    .into(),
                    ..Default::default()
                },
            )]
            .into(),
            entry: None,
        },
        modules: vec![MirModule {
            structures: vec![StructLayout {
                declaration: id.clone(),
                arguments: vec![],
                fields: vec![],
            }],
            ..empty_module(identity)
        }],
    };
    program.modules[0]
        .abi
        .public_items
        .push(PublicItem::Type(TypeDef {
            name: "Record".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        }));
    let verified = verify_program(program.clone(), &Default::default()).unwrap();
    let bytes = encode_program(&verified, &Default::default()).unwrap();
    let decoded = decode_program(&bytes, &Default::default()).unwrap();
    assert_eq!(
        encode_program(&decoded, &Default::default()).unwrap(),
        bytes
    );
    assert_eq!(decoded.exports().namespaces.len(), 1);
    assert!(decoded.modules()[0].functions.is_empty());

    // A layout is not a declaration inventory. This now fails at module
    // membership before the other mutations exercise export validation itself.
    let mut no_authority = program.clone();
    no_authority.modules[0].abi.public_items.clear();
    assert!(matches!(
        verify_program(no_authority, &Default::default()).unwrap_err().kind,
        ProgramErrorKind::Verification(error)
            if error.kind == MirVerificationErrorKind::InvalidInstance
    ));
    for export in [
        TypeExport::Declaration(id.clone()),
        program.exports.namespaces.values().next().unwrap().types["Alias"].clone(),
    ] {
        let mut missing = program.clone();
        missing.modules[0].structures.clear();
        missing
            .exports
            .namespaces
            .values_mut()
            .next()
            .unwrap()
            .types
            .insert("Alias".into(), export);
        assert!(matches!(
            verify_program(missing, &Default::default())
                .unwrap_err()
                .kind,
            ProgramErrorKind::InvalidExports
        ));
    }

    let hidden = root.child(DefinitionKind::Struct, "Hidden", 0).unwrap();
    let mut specialized = program;
    let PublicItem::Type(record) = &mut specialized.modules[0].abi.public_items[0] else {
        panic!("nominal fixture");
    };
    record.generic_params.push(GenericParam {
        owner: (&id).into(),
        position: 0,
    });
    specialized.modules[0].structures[0]
        .arguments
        .push(Ty::Struct(NominalTy {
            declaration: hidden.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        }));
    specialized.modules[0].structures.push(StructLayout {
        declaration: hidden.clone(),
        arguments: vec![],
        fields: vec![],
    });
    specialized.modules[0]
        .abi
        .private_types
        .push(TypeDeclaration {
            declaration: hidden.clone(),
            definition: TypeDef {
                name: "Hidden".into(),
                kind: TypeDefKind::Struct,
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        });
    specialized
        .exports
        .namespaces
        .values_mut()
        .next()
        .unwrap()
        .types = [("Record".into(), TypeExport::Declaration(id))].into();
    let verified = verify_program(specialized, &Default::default()).unwrap();
    let bytes = encode_program(&verified, &Default::default()).unwrap();
    let decoded = decode_program(&bytes, &Default::default()).unwrap();
    assert_eq!(decoded.modules()[0].abi.private_types.len(), 1);
    assert_eq!(decoded.modules()[0].abi.public_items.len(), 1);
    assert_eq!(
        encode_program(&decoded, &Default::default()).unwrap(),
        bytes
    );
}

#[test]
fn type_exports_mir_require_exact_public_declaration_in_consumed_closure() {
    let consumer = ModuleIdentity::single_file("consumer.kgr");
    let owner = ModuleIdentity::single_file("provider.kgr");
    let root = DefinitionId::root(consumer.clone()).unwrap();
    let owner_root = DefinitionId::root(owner.clone()).unwrap();
    let declared = owner_root
        .child(DefinitionKind::Trait, "Marker", 0)
        .unwrap();
    let unbacked = root.child(DefinitionKind::Trait, "Marker", 0).unwrap();
    let exports = |id: DefinitionId| ProgramExports {
        namespaces: [(
            consumer.clone(),
            ExportNamespace {
                types: [("Alias".into(), TypeExport::Declaration(id))].into(),
                ..Default::default()
            },
        )]
        .into(),
        entry: None,
    };
    let mut provider = empty_module(owner.clone());
    provider.abi.public_items.push(PublicItem::Trait(TraitDef {
        name: "Marker".into(),
        associated_consts: vec![],
        supertraits: vec![],
        generic_params: vec![],
        bounds: vec![],
        methods: vec![],
        associated_types: vec![],
        conversion_adapter: None,
    }));
    let mut program = MirProgram {
        update_evidence: crate::program::updates::empty(),
        root: consumer.clone(),
        exports: exports(declared.clone()),
        modules: vec![
            MirModule {
                dependencies: vec![owner],
                ..empty_module(consumer.clone())
            },
            provider,
        ],
    };
    let cancel = CancellationToken::default();
    verify_program(program.clone(), &cancel).unwrap();

    program.exports = exports(unbacked);
    assert!(matches!(
        verify_program(program.clone(), &cancel).unwrap_err().kind,
        ProgramErrorKind::InvalidExports
    ));

    // A structurally valid name does not stand in for a missing supplier.
    program.exports = exports(declared);
    program.modules.pop().unwrap();
    program.modules[0].dependencies.clear();
    assert!(matches!(
        verify_program(program, &cancel).unwrap_err().kind,
        ProgramErrorKind::InvalidExports
    ));
}
