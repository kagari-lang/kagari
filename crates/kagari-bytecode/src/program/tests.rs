//! Linked artifact admission, including declaration scope and cancellation.
use super::*;
use crate::artifact::{ArtifactValidationError, KbcArtifact};
use crate::verifier::verify_module;
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_contract::layout::StructLayout;
use kagari_types::declaration::{TypeDef, TypeDefKind};
use std::cell::Cell;

thread_local! {
    static INTERRUPT: Cell<(usize, Option<usize>)> = const { Cell::new((0, None)) };
}

pub(super) fn after_module(cancel: &CancellationToken) {
    INTERRUPT.with(|state| {
        let (count, stop) = state.get();
        state.set((count + 1, stop));
        if stop == Some(count + 1) {
            cancel.cancel();
        }
    });
}

#[test]
fn external_artifact_cancellation_during_graph_validation_never_returns_a_seal() {
    let modules = (0..32)
        .map(|index| BytecodeModule {
            identity: ModuleIdentity::single_file(format!("module{index}.kgr")),
            dependencies: if index == 0 {
                (1..32).map(ModuleRef::new).collect()
            } else {
                vec![]
            },
            ..Default::default()
        })
        .collect();
    let artifact = KbcArtifact::from_program(
        BytecodeProgram {
            update_evidence: crate::program::updates::empty(),
            root: ModuleRef::new(0),
            modules,
            exports: Default::default(),
        },
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let cancel = CancellationToken::default();
    INTERRUPT.set((0, Some(16)));
    let result = artifact.into_verified(&Default::default(), &cancel);
    assert!(matches!(
        result,
        Err(ArtifactValidationError::Bytecode(
            BytecodeVerificationError::Cancelled
        ))
    ));
    assert_eq!(INTERRUPT.get().0, 16);
    INTERRUPT.set((0, None));
}

#[test]
fn linked_declaration_budget_includes_implicit_names_across_modules() {
    let cancel = CancellationToken::default();
    let module = |name: &str| BytecodeModule {
        identity: ModuleIdentity::single_file(name),
        public_items: vec![PublicItem::Type(TypeDef {
            name: "Marker".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        })],
        ..Default::default()
    };
    let mut program = BytecodeProgram {
        root: ModuleRef::new(0),
        modules: vec![module("consumer.kgr"), module("supplier.kgr")],
        exports: Default::default(),
        update_evidence: updates::empty(),
    };
    program.modules[0].dependencies.push(ModuleRef::new(1));
    // Each module contributes its root and a public type name not encoded as an ID.
    verify_graph_inner(&program, 4, &cancel).unwrap();
    assert_eq!(
        verify_graph_inner(&program, 3, &cancel).unwrap_err(),
        BytecodeVerificationError::InvalidPublicAbi
    );
}

#[test]
fn copied_layout_needs_an_exact_declaration_in_the_consumers_closure() {
    let supplier = ModuleIdentity::single_file("supplier.kgr");
    let owner = DefinitionId::root(supplier.clone()).unwrap();
    let layout = StructLayout {
        declaration: owner.child(DefinitionKind::Struct, "Parcel", 0).unwrap(),
        arguments: vec![],
        fields: vec![],
    };
    let program = BytecodeProgram {
        root: ModuleRef::new(0),
        modules: vec![
            BytecodeModule {
                identity: ModuleIdentity::single_file("root.kgr"),
                dependencies: vec![ModuleRef::new(1), ModuleRef::new(2)],
                ..Default::default()
            },
            BytecodeModule {
                identity: ModuleIdentity::single_file("consumer.kgr"),
                dependencies: vec![ModuleRef::new(2)],
                structures: vec![layout.clone()],
                ..Default::default()
            },
            BytecodeModule {
                identity: supplier,
                structures: vec![layout],
                public_items: vec![PublicItem::Type(TypeDef {
                    name: "Parcel".into(),
                    kind: TypeDefKind::Struct,
                    generic_params: vec![],
                    bounds: vec![],
                    fields: vec![],
                    variants: vec![],
                })],
                ..Default::default()
            },
        ],
        exports: Default::default(),
        update_evidence: updates::empty(),
    };
    let cancel = CancellationToken::default();
    verify_module(&program.modules[2], &cancel).unwrap();
    let artifact = KbcArtifact::from_program(program, Default::default(), &cancel).unwrap();
    let load = |artifact: &KbcArtifact| {
        let bytes = artifact.to_bytes().unwrap();
        KbcArtifact::from_bytes(&bytes)
            .unwrap()
            .validate_for_loader(&Default::default(), &cancel)
    };
    load(&artifact).unwrap();

    // The consumer still depends on the right supplier, but a well-formed name
    // under that supplier and a copied layout do not establish a declaration.
    let mut undeclared = artifact.clone();
    undeclared.program.modules[1].structures[0].declaration = owner
        .child(DefinitionKind::Struct, "Undeclared", 0)
        .unwrap();
    assert!(matches!(
        load(&undeclared),
        Err(ArtifactValidationError::Bytecode(
            BytecodeVerificationError::InvalidPublicAbi
        ))
    ));

    // The exact declaration is still linked for the root, just not for this sibling.
    let mut sibling = artifact;
    let consumer = &mut sibling.program.modules[1];
    consumer.dependencies.clear();
    assert_eq!(
        verify_module(consumer, &cancel),
        Err(BytecodeVerificationError::InvalidPublicAbi)
    );
    assert!(matches!(
        load(&sibling),
        Err(ArtifactValidationError::Bytecode(
            BytecodeVerificationError::InvalidPublicAbi
        ))
    ));
}
