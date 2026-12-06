use super::{EvidenceRecord, Node, Selection};
use crate::declarations::{
    callable::CallableImplementation, wire::native::NativeCallableRequirementRecord,
};
use crate::{
    call_contracts::{
        construction::{evidence::ConstructionRequirement, wire::ConstructionRequirementRecord},
        shared::SharedCall,
        wire::{SharedCallEntryRecord, SharedMethodWitnessRecord},
        witness::SharedMethodWitness,
    },
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication,
        wire::module::InterfaceTableApplicationRecord,
    },
};
use bincode::{DefaultOptions, Options};
use kagari_base::identity::{
    DefinitionKind, ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError,
    wire::PortableDefinitionTable,
};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

#[test]
fn flat_operation_records_reject_invalid_tree_shapes_and_depth() {
    let root = DefinitionId::root(ModuleIdentity::single_file("operation-wire.kgr")).unwrap();
    let declaration = root.child(DefinitionKind::Trait, "Protocol", 0).unwrap();
    let member = declaration.child(DefinitionKind::Method, "eq", 0).unwrap();
    let function = root.child(DefinitionKind::Function, "adapter", 0).unwrap();
    let table = InterfaceTableApplication {
        key: (root
            .child(DefinitionKind::Impl, "ProtocolForI32", 0)
            .unwrap())
        .into(),
        arguments: vec![],
    };
    let encoding = PortableDefinitionTable::encode(&[
        declaration.clone(),
        member.clone(),
        function.clone(),
        table.key.authored().unwrap().clone(),
    ])
    .unwrap();
    let decoding = encoding.table.decode().unwrap();
    // Codec shape is independent of the later semantic adapter proof.
    let requirement = NativeCallableRequirement {
        receiver: Ty::builtin(BuiltinType::I32),
        interface: NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        },
        member,
        arguments: vec![],
    };
    let call = SharedCall {
        constructions: vec![],
        receiver_access: None,
        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration: function,
            arguments: vec![],
        },
        implementation: CallableImplementation::Script,
        arguments: vec![requirement.receiver.clone()],
        signature: Signature {
            params: vec![requirement.receiver.clone(); 2],
            result: Ty::builtin(BuiltinType::Bool),
        },
        operations: vec![],
    };
    let leaf = || {
        Node::Forward(Box::new(
            NativeCallableRequirementRecord::encode(&requirement, &encoding, &Default::default())
                .unwrap(),
        ))
    };
    let parent = |children| Node::SharedAdapter {
        requirement: NativeCallableRequirementRecord::encode(
            &requirement,
            &encoding,
            &Default::default(),
        )
        .unwrap(),
        entry: Box::new(
            SharedCallEntryRecord::encode(&call, &encoding, &Default::default()).unwrap(),
        ),
        operations: children,
        constructions: 0,
    };
    let method = |children| Node::SharedMethod {
        entry: Box::new(
            SharedMethodWitnessRecord::encode(
                &SharedMethodWitness {
                    constructions: vec![],
                    requirement: requirement.clone(),
                    implementation: table.clone(),
                    operations: vec![],
                },
                &encoding,
                &Default::default(),
            )
            .unwrap(),
        ),
        operations: children,
        constructions: 0,
    };
    for nodes in [
        vec![],
        vec![leaf(), leaf()],
        vec![parent(2), leaf()],
        vec![method(2), leaf()],
    ] {
        assert!(matches!(
            EvidenceRecord { nodes }.decode_operation(&decoding, &Default::default()),
            Err(DefinitionReferenceError::InvalidContract)
        ));
    }
    for depth in [64, 65] {
        let nodes = (0..depth)
            .map(|index| if index % 2 == 0 { parent(1) } else { method(1) })
            .chain([leaf()])
            .collect();
        let bytes = DefaultOptions::new()
            .with_fixint_encoding()
            .serialize(&EvidenceRecord { nodes })
            .unwrap();
        let record: EvidenceRecord = DefaultOptions::new()
            .with_fixint_encoding()
            .deserialize(&bytes)
            .unwrap();
        let decoded = record.decode_operation(&decoding, &Default::default());
        if depth == 64 {
            assert_eq!(decoded.unwrap().walk().count(), 65);
        } else {
            assert!(matches!(
                decoded,
                Err(DefinitionReferenceError::LimitExceeded)
            ));
        }
    }
    let construction = |operations| Node::Construction {
        requirement: ConstructionRequirementRecord::encode(
            &ConstructionRequirement {
                receiver: requirement.receiver.clone(),
                interface: requirement.interface.clone(),
            },
            &encoding,
            &Default::default(),
        )
        .unwrap(),
        selection: Selection::Declared {
            implementation: InterfaceTableApplicationRecord::encode(
                &table,
                &encoding,
                &Default::default(),
            )
            .unwrap(),
            operations,
            constructions: 0,
        },
    };
    let constructor_method = || {
        let mut node = method(0);
        if let Node::SharedMethod { constructions, .. } = &mut node {
            *constructions = 1;
        }
        node
    };
    for nodes in [
        vec![method(1), construction(0)],
        vec![constructor_method(), leaf()],
        vec![construction(0)],
    ] {
        assert!(matches!(
            EvidenceRecord { nodes }.decode_operation(&decoding, &Default::default()),
            Err(DefinitionReferenceError::InvalidContract)
        ));
    }
    for depth in [64, 65] {
        let nodes = (0..depth)
            .map(|index| {
                if index % 2 == 0 {
                    constructor_method()
                } else {
                    construction(1)
                }
            })
            .chain([if depth % 2 == 0 {
                leaf()
            } else {
                construction(0)
            }])
            .collect();
        let decoded = EvidenceRecord { nodes }.decode_operation(&decoding, &Default::default());
        if depth == 64 {
            assert_eq!(decoded.unwrap().walk().count(), 33);
        } else {
            assert!(matches!(
                decoded,
                Err(DefinitionReferenceError::LimitExceeded)
            ));
        }
    }
    assert!(
        DefaultOptions::new()
            .with_fixint_encoding()
            .deserialize::<EvidenceRecord>(&4097u64.to_le_bytes())
            .is_err()
    );
}
