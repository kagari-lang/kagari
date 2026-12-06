//! Source-free export authority survives encoding; forged leaves never gain a seal.

use crate::{
    artifact::KbcArtifact,
    module::BytecodeModule,
    program::{BytecodeProgram, ModuleRef, verify_program},
    verifier::BytecodeVerificationError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        FieldDef, TraitDef, TypeDeclaration, TypeDef, TypeDefKind, native::NativeStorageLayout,
    },
    exec_types::{PublicItem, TraitContract, proofs::ProofCatalog},
    exports::{
        ExportNamespace, ProgramExports, TypeExport,
        type_validation::{TypeExportModule, TypeExportValidator},
    },
    layout::{StructFieldLayout, StructLayout},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty, TyKind, substitution::TypeTransformError},
    visibility::Visibility,
};

use std::cell::Cell;

thread_local! {
    static CANCEL_TYPE_PROOF: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn before_type_validation(cancel: &CancellationToken) {
    if CANCEL_TYPE_PROOF.replace(false) {
        cancel.cancel();
    }
}

fn application(declaration: DefinitionId, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    }
}

fn fixture() -> (BytecodeProgram, DefinitionId) {
    let identity = ModuleIdentity::single_file("api.kgr");

    let hidden = ModuleIdentity::single_file("hidden.kgr");
    let root = DefinitionId::root(hidden.clone()).unwrap();
    let id = root.child(DefinitionKind::Struct, "Cell", 0).unwrap();
    let field = id.child(DefinitionKind::Field, "value", 0).unwrap();
    let parameter = GenericParam {
        owner: (&id).into(),
        position: 0,
    };
    let int = Ty::builtin(BuiltinType::I32);
    let program = BytecodeProgram {
        update_evidence: crate::program::updates::empty(),
        root: ModuleRef::new(0),
        exports: ProgramExports {
            namespaces: [(
                identity.clone(),
                ExportNamespace {
                    types: [
                        ("Cell".into(), TypeExport::Declaration(id.clone())),
                        (
                            "IntCell".into(),
                            TypeExport::Closed(Ty::structure(application(
                                id.clone(),
                                vec![int.clone()],
                            ))),
                        ),
                        ("Erased".into(), TypeExport::OpenAlias { arity: 1 }),
                    ]
                    .into(),
                    ..Default::default()
                },
            )]
            .into(),
            entry: None,
        },
        modules: vec![
            BytecodeModule {
                identity,
                dependencies: vec![ModuleRef::new(1)],
                ..Default::default()
            },
            BytecodeModule {
                identity: hidden,
                public_items: vec![PublicItem::Type(TypeDef {
                    name: "Cell".into(),
                    kind: TypeDefKind::Struct,
                    generic_params: vec![parameter.clone()],
                    bounds: vec![],
                    variants: vec![],
                    fields: vec![FieldDef {
                        host_policy: None,
                        visibility: Visibility::Private,
                        name: "value".into(),
                        ty: parameter.as_type(),
                        mutable: true,
                    }],
                })],
                structures: vec![StructLayout {
                    declaration: id.clone(),
                    arguments: vec![int.clone()],
                    fields: vec![StructFieldLayout {
                        visibility: Visibility::Private,
                        declaration: field,
                        name: "value".into(),
                        ty: int,
                        mutable: true,
                    }],
                }],
                ..Default::default()
            },
        ],
    };
    (program, id)
}

fn replace(program: &mut BytecodeProgram, export: TypeExport) {
    let root = program.modules[0].identity.clone();
    program.exports.namespaces.get_mut(&root).unwrap().types = [("Target".into(), export)].into();
}

#[test]
fn type_exports_roundtrip_without_source_functions_or_public_owner_navigation() {
    let (program, _) = fixture();
    let artifact =
        KbcArtifact::from_program(program, Default::default(), &Default::default()).unwrap();
    let bytes = artifact.to_bytes().unwrap();

    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    decoded
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    assert!(
        decoded
            .program
            .modules
            .iter()
            .all(|module| module.functions.is_empty())
    );
    assert_eq!(decoded.program.exports.namespaces.len(), 1);
}

#[test]
fn type_exports_require_exact_public_declaration_in_consumed_closure() {
    let (mut program, _) = fixture();
    let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let owner = DefinitionId::root(program.modules[1].identity.clone()).unwrap();
    let declared = owner.child(DefinitionKind::Trait, "Marker", 0).unwrap();
    let unbacked = root.child(DefinitionKind::Trait, "Marker", 0).unwrap();
    program.modules[1]
        .public_items
        .push(PublicItem::Trait(marker_trait("Marker")));

    let cancel = CancellationToken::default();

    replace(&mut program, TypeExport::Declaration(declared.clone()));
    verify_program(&program, &cancel).unwrap();

    // A well-formed name in an admitted module cannot borrow the other module's ABI.
    replace(&mut program, TypeExport::Declaration(unbacked));
    assert!(matches!(
        verify_program(&program, &cancel),
        Err(BytecodeVerificationError::InvalidProgramExports)
    ));

    // Keep the actual declaration's exact name, but stop consuming its owner.
    replace(&mut program, TypeExport::Declaration(declared));
    program.modules.pop().unwrap();
    program.modules[0].dependencies.clear();
    assert!(matches!(
        verify_program(&program, &cancel),
        Err(BytecodeVerificationError::InvalidProgramExports)
    ));
}

#[test]
fn type_exports_reject_nonpublic_wrong_kind_arity_and_nonconcrete_targets() {
    let (program, id) = fixture();
    verify_program(&program, &Default::default()).unwrap();
    let owner = DefinitionId::root(program.modules[1].identity.clone()).unwrap();
    let unbacked = owner.child(DefinitionKind::Struct, "Missing", 0).unwrap();
    let occurrence = owner.child(DefinitionKind::Struct, "Cell", 1).unwrap();
    let nested = id.child(DefinitionKind::Struct, "Nested", 0).unwrap();
    let trait_id = owner.child(DefinitionKind::Trait, "Missing", 0).unwrap();
    let member = trait_id
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let mut associated = application(id.clone(), vec![int.clone()]);
    associated
        .associated_types
        .insert(member.clone(), int.clone());
    let forged = [
        TypeExport::Declaration(occurrence),
        TypeExport::Declaration(nested),
        TypeExport::Closed(Ty::structure(application(unbacked, vec![]))),
        TypeExport::Closed(Ty::enumeration(application(id.clone(), vec![int.clone()]))),
        TypeExport::Closed(Ty::structure(application(id.clone(), vec![]))),
        TypeExport::Closed(Ty::structure(application(
            id.clone(),
            vec![int.clone(), int.clone()],
        ))),
        TypeExport::Closed(Ty::structure(associated)),
        TypeExport::Closed(Ty::tuple(vec![Ty::parameter(GenericParam {
            owner: id.into(),
            position: 0,
        })])),
        TypeExport::Closed(Ty::array(Box::new(Ty::self_type(trait_id.clone())))),
        TypeExport::Closed(Ty::new(TyKind::Projection {
            arguments: vec![],
            receiver: Box::new(int),
            interface: Box::new(application(trait_id, vec![])),
            member,
        })),
    ];
    for export in forged {
        let mut forged = program.clone();
        replace(&mut forged, export.clone());
        assert!(
            matches!(
                verify_program(&forged, &Default::default()),
                Err(BytecodeVerificationError::InvalidProgramExports)
            ),
            "{export:?}"
        );
    }
}

#[test]
fn type_exports_require_exact_closed_layout_and_declaration_owned_templates() {
    let (program, id) = fixture();
    let int = Ty::builtin(BuiltinType::I32);
    let boolean = Ty::builtin(BuiltinType::Bool);
    let mut missing = program.clone();
    missing.modules[1].structures.clear();
    assert!(matches!(
        verify_program(&missing, &Default::default()),
        Err(BytecodeVerificationError::InvalidProgramExports)
    ));
    replace(&mut missing, TypeExport::Declaration(id.clone()));
    verify_program(&missing, &Default::default()).unwrap();

    let mut template = program.clone();
    replace(&mut template, TypeExport::Declaration(id.clone()));
    let parameter = GenericParam {
        owner: (&id).into(),
        position: 0,
    }
    .as_type();
    template.modules[1].structures[0].arguments = vec![parameter.clone()];
    template.modules[1].structures[0].fields[0].ty = parameter;
    verify_program(&template, &Default::default()).unwrap();
    let root = DefinitionId::root(program.modules[1].identity.clone()).unwrap();
    let other = root
        .child(DefinitionKind::Function, "unrelated", 0)
        .unwrap();
    template.modules[1].structures[0].arguments[0] = GenericParam {
        owner: other.into(),
        position: 0,
    }
    .as_type();
    assert!(verify_program(&template, &Default::default()).is_err());

    let mut mismatched = program.clone();
    mismatched.modules[1].structures[0].fields[0].ty = boolean.clone();
    assert!(verify_program(&mismatched, &Default::default()).is_err());
    let mut wrong_application = program.clone();
    replace(
        &mut wrong_application,
        TypeExport::Closed(Ty::structure(application(id.clone(), vec![boolean]))),
    );
    assert!(matches!(
        verify_program(&wrong_application, &Default::default()),
        Err(BytecodeVerificationError::InvalidProgramExports)
    ));

    let mut nongeneric = program;
    if let PublicItem::Type(record) = &mut nongeneric.modules[1].public_items[0] {
        record.generic_params.clear();
        record.fields[0].ty = int;
    }
    nongeneric.modules[1].structures.clear();
    replace(&mut nongeneric, TypeExport::Declaration(id));
    assert!(matches!(
        verify_program(&nongeneric, &Default::default()),
        Err(BytecodeVerificationError::InvalidProgramExports)
    ));
}

#[test]
fn type_exports_cannot_borrow_function_assumptions_for_nominal_bounds() {
    let (mut program, id) = fixture();
    let root = DefinitionId::root(program.modules[1].identity.clone()).unwrap();
    let interface = root.child(DefinitionKind::Trait, "Required", 0).unwrap();
    program.modules[1]
        .public_items
        .push(PublicItem::Trait(TraitDef {
            name: "Required".into(),
            associated_consts: vec![],
            supertraits: vec![],
            generic_params: vec![],
            bounds: vec![],
            methods: vec![],
            associated_types: vec![],
            conversion_adapter: None,
        }));
    if let PublicItem::Type(record) = &mut program.modules[1].public_items[0] {
        record.bounds.push(GenericBound {
            ty: GenericParam {
                owner: (&id).into(),
                position: 0,
            }
            .as_type(),
            constraints: vec![application(interface, vec![])],
        });
    }
    replace(
        &mut program,
        TypeExport::Closed(Ty::structure(application(
            id,
            vec![Ty::builtin(BuiltinType::I32)],
        ))),
    );
    assert!(matches!(
        verify_program(&program, &Default::default()),
        Err(BytecodeVerificationError::InvalidProgramExports)
    ));
}

fn marker_trait(name: &str) -> TraitDef {
    TraitDef {
        name: name.into(),
        associated_consts: vec![],
        supertraits: vec![],
        generic_params: vec![],
        bounds: vec![],
        methods: vec![],
        associated_types: vec![],
        conversion_adapter: None,
    }
}

#[test]
fn type_exports_open_declaration_keeps_private_layout_arguments_private() {
    let (mut program, cell) = fixture();
    let root = DefinitionId::root(program.modules[1].identity.clone()).unwrap();
    let hidden = root.child(DefinitionKind::Struct, "Hidden", 0).unwrap();
    let argument = Ty::structure(application(hidden.clone(), vec![]));
    program.modules[1].structures[0].arguments = vec![argument.clone()];
    program.modules[1].structures[0].fields[0].ty = argument.clone();
    program.modules[1].structures.push(StructLayout {
        declaration: hidden.clone(),
        arguments: vec![],
        fields: vec![],
    });
    program.modules[1].private_types.push(TypeDeclaration {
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
    // Private declaration evidence admits the specialization without adding a
    // public type path or requiring an exported closed alias to Hidden.
    program.exports = ProgramExports::default();
    verify_program(&program, &Default::default()).unwrap();
    program.exports.namespaces.insert(
        program.modules[0].identity.clone(),
        ExportNamespace::default(),
    );
    replace(&mut program, TypeExport::Declaration(cell.clone()));
    verify_program(&program, &Default::default())
        .expect("an open public declaration must admit a checked private specialization");
    let artifact =
        KbcArtifact::from_program(program.clone(), Default::default(), &Default::default())
            .unwrap();
    let bytes = artifact.to_bytes().unwrap();

    let decoded = KbcArtifact::from_bytes(&bytes).unwrap();
    decoded
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();
    assert_eq!(decoded.program.modules[1].private_types.len(), 1);
    assert_eq!(decoded.program.modules[1].public_items.len(), 1);
    assert_eq!(decoded.to_bytes().unwrap(), bytes);

    let mut mismatched = program.clone();
    let field = hidden.child(DefinitionKind::Field, "extra", 0).unwrap();
    mismatched.modules[1].structures[1]
        .fields
        .push(StructFieldLayout {
            visibility: Visibility::Private,
            declaration: field,
            name: "extra".into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: false,
        });
    assert!(verify_program(&mismatched, &Default::default()).is_err());
    for export in [
        TypeExport::Declaration(hidden),
        TypeExport::Closed(argument.clone()),
        TypeExport::Closed(Ty::structure(application(cell, vec![argument]))),
    ] {
        // Prove Cell's private specialization first, then ensure that cached
        // dependency evidence cannot authorize a later public target.
        program
            .exports
            .namespaces
            .values_mut()
            .next()
            .unwrap()
            .types
            .insert("ZHidden".into(), export);
        assert!(matches!(
            verify_program(&program, &Default::default()),
            Err(BytecodeVerificationError::InvalidProgramExports)
        ));
    }
}

#[test]
fn type_exports_check_nested_bounds_in_open_declaration_layouts() {
    let (mut program, id) = fixture();
    let root = DefinitionId::root(program.modules[1].identity.clone()).unwrap();
    let required = root.child(DefinitionKind::Trait, "Required", 0).unwrap();
    let restricted = root.child(DefinitionKind::Struct, "Restricted", 0).unwrap();
    let parameter = GenericParam {
        owner: (&restricted).into(),
        position: 0,
    };
    program.modules[1].public_items.extend([
        PublicItem::Trait(marker_trait("Required")),
        PublicItem::Type(TypeDef {
            name: "Restricted".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![parameter.clone()],
            bounds: vec![GenericBound {
                ty: parameter.as_type(),
                constraints: vec![application(required, vec![])],
            }],
            fields: vec![],
            variants: vec![],
        }),
    ]);
    let nested = Ty::structure(application(
        restricted.clone(),
        vec![Ty::builtin(BuiltinType::I32)],
    ));
    program.modules[1].structures[0].arguments = vec![nested.clone()];
    program.modules[1].structures[0].fields[0].ty = nested;
    program.modules[1].structures.push(StructLayout {
        declaration: restricted.clone(),
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        fields: vec![],
    });
    replace(&mut program, TypeExport::Declaration(id));
    for private in [false, true] {
        let mut candidate = program.clone();
        if private {
            let PublicItem::Type(record) = candidate.modules[1].public_items.remove(2) else {
                panic!("nested nominal fixture");
            };
            candidate.modules[1].private_types.push(TypeDeclaration {
                declaration: restricted.clone(),
                definition: record,
            });
        }
        assert!(
            matches!(
                verify_program(&candidate, &Default::default()),
                Err(BytecodeVerificationError::InvalidProgramExports)
            ),
            "private dependency: {private}"
        );
        if private {
            candidate.modules[1].private_types[0]
                .definition
                .bounds
                .clear();
        } else if let PublicItem::Type(record) = &mut candidate.modules[1].public_items[2] {
            record.bounds.clear();
        }
        verify_program(&candidate, &Default::default()).unwrap();
    }
}

#[test]
fn type_exports_public_trait_alias_can_retain_private_supertrait_proofs() {
    let (mut program, _) = fixture();
    let root = DefinitionId::root(program.modules[1].identity.clone()).unwrap();
    let sealed = root.child(DefinitionKind::Trait, "Sealed", 0).unwrap();
    let api = root.child(DefinitionKind::Trait, "Api", 0).unwrap();
    program.modules[1].trait_contracts.push(TraitContract {
        declaration: sealed.clone(),
        abi: marker_trait("Sealed"),
    });
    let mut record = marker_trait("Api");
    record.supertraits.push(application(sealed.clone(), vec![]));
    program.modules[1]
        .public_items
        .push(PublicItem::Trait(record));
    replace(
        &mut program,
        TypeExport::Closed(Ty::interface(application(api, vec![]))),
    );
    verify_program(&program, &Default::default()).unwrap();
    for export in [
        TypeExport::Declaration(sealed.clone()),
        TypeExport::Closed(Ty::interface(application(sealed, vec![]))),
    ] {
        replace(&mut program, export);
        assert!(matches!(
            verify_program(&program, &Default::default()),
            Err(BytecodeVerificationError::InvalidProgramExports)
        ));
    }
}

#[test]
fn type_exports_index_many_layouts_and_reuse_alias_proofs_with_bounded_work() {
    let identity = ModuleIdentity::single_file("many_types.kgr");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let mut items = vec![];
    let mut layouts = vec![];
    for index in 0..32_768 {
        let name = format!("Record{index}");
        let id = root.child(DefinitionKind::Struct, &name, 0).unwrap();
        items.push(PublicItem::Type(TypeDef {
            name,
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        }));
        layouts.push(StructLayout {
            declaration: id,
            arguments: vec![],
            fields: vec![],
        });
    }
    let cancel = CancellationToken::default();
    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    // Isolate the shared export owner; unrelated graph passes have their own costs.
    let validator = TypeExportValidator::new(
        [TypeExportModule {
            identity: &identity,
            public_items: &items,
            private_types: &[],
            structures: &layouts,
        }],
        &catalog,
        &cancel,
    )
    .unwrap();
    let last = layouts.last().unwrap().declaration.clone();
    let declaration = TypeExport::Declaration(last.clone());
    let closed = TypeExport::Closed(Ty::structure(application(last, vec![])));
    for _ in 0..32_768 {
        validator.validate(&declaration).unwrap();
        validator.validate(&closed).unwrap();
    }
    let wide = TypeExport::Closed(Ty::tuple(vec![Ty::builtin(BuiltinType::Unit); 4095]));
    let mut exhausted = false;
    for _ in 0..2048 {
        if validator.validate(&wide) == Err(TypeTransformError::LimitExceeded) {
            exhausted = true;
            break;
        }
    }
    assert!(
        exhausted,
        "one shared budget must bound repeated wide aliases"
    );
    cancel.cancel();
    assert_eq!(
        validator.validate(&closed),
        Err(TypeTransformError::Cancelled)
    );
    assert!(matches!(
        TypeExportValidator::new(
            [TypeExportModule {
                identity: &identity,
                public_items: &items,
                private_types: &[],
                structures: &layouts,
            }],
            &catalog,
            &cancel
        ),
        Err(TypeTransformError::Cancelled)
    ));
}

#[test]
fn type_exports_bytecode_preserves_cancellation_inside_leaf_proof() {
    let (program, _) = fixture();
    let cancel = CancellationToken::default();

    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    CANCEL_TYPE_PROOF.set(true);
    // Call the export boundary directly: the outer graph verifier's cancellation
    // check must not conceal a lost cancellation error in this callback.
    let result = super::exports::verify(&program, &catalog, &cancel);
    assert!(matches!(result, Err(BytecodeVerificationError::Cancelled)));
    assert!(!CANCEL_TYPE_PROOF.get());
}

#[test]
fn type_exports_keep_native_storage_distinct_from_script_structs() {
    let identity = ModuleIdentity::single_file("native.kgr");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let id = root.child(DefinitionKind::NativeType, "Object", 0).unwrap();
    let mut program = BytecodeProgram {
        update_evidence: crate::program::updates::empty(),
        root: ModuleRef::new(0),
        exports: ProgramExports {
            namespaces: [(identity.clone(), ExportNamespace::default())].into(),
            entry: None,
        },
        modules: vec![BytecodeModule {
            identity,
            public_items: vec![PublicItem::Type(TypeDef {
                name: "Object".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            })],
            ..Default::default()
        }],
    };
    for export in [
        TypeExport::Declaration(id.clone()),
        TypeExport::Closed(Ty::native_object(application(id.clone(), vec![]))),
    ] {
        replace(&mut program, export);
        verify_program(&program, &Default::default()).unwrap();
    }
    replace(
        &mut program,
        TypeExport::Closed(Ty::structure(application(id, vec![]))),
    );
    assert!(matches!(
        verify_program(&program, &Default::default()),
        Err(BytecodeVerificationError::InvalidProgramExports)
    ));
}
