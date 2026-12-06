use kagari_base::identity::wire::PortableDefinitionTable;

use super::*;
use crate::call_contracts::construction::evidence::ConstructionRequirement;
use crate::{
    declarations::callable::CallableImplementation,
    effects::EffectSet,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    native_import::callables::NativeCallableOrigin,
};
use bincode::{DefaultOptions, Options};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, references::DefinitionReferences};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

#[test]
fn concrete_operation_leaf_round_trips_only_in_an_operation_position() {
    let cancel = CancellationToken::default();
    let root = DefinitionId::root(ModuleIdentity::single_file("operation-wire.kgr")).unwrap();
    let interface = root.child(DefinitionKind::Trait, "Convert", 0).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "ConvertI32", 0).unwrap();
    let member = interface
        .child(DefinitionKind::Method, "convert", 0)
        .unwrap();
    let target = implementation
        .child(DefinitionKind::Method, "convert", 0)
        .unwrap();
    let scalar = Ty::builtin(BuiltinType::I32);
    let view = NominalTy {
        declaration: interface,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let operation = NativeCallableApplication {
        origin: NativeCallableOrigin::Implementation,
        requirement: NativeCallableRequirement {
            receiver: scalar.clone(),
            interface: view.clone(),
            member,
            arguments: vec![],
        },
        instance: ConcreteFunctionIdentity {
            declaration: target,
            arguments: vec![],
            generated: None,
        },
        implementation: CallableImplementation::Script,
        signature: Signature {
            params: vec![],
            result: scalar.clone(),
        },
        effects: EffectSet::native_call(),
    };
    let construction = ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver: scalar,
            interface: view,
        },
        selection: ConstructionSelection::Declared {
            implementation: InterfaceTableApplication {
                key: implementation.into(),
                arguments: vec![],
            },
            operations: vec![operation],
            constructions: vec![],
        },
    };
    let mut ids = Vec::new();
    construction
        .visit_definition_ids(
            &mut |id| {
                ids.push(id.clone());
                Ok(())
            },
            &cancel,
        )
        .unwrap();
    let encoding = PortableDefinitionTable::encode(&ids).unwrap();
    let decoding = encoding.table.decode().unwrap();
    let record = EvidenceRecord::encode_construction(&construction, &encoding, &cancel).unwrap();
    let codec = DefaultOptions::new().with_fixint_encoding();
    let bytes = codec.serialize(&record).unwrap();
    let record: EvidenceRecord = codec.deserialize(&bytes).unwrap();
    assert_eq!(
        record.decode_construction(&decoding, &cancel).unwrap(),
        construction
    );

    let mut record: EvidenceRecord = codec.deserialize(&bytes).unwrap();
    let Node::Construction {
        selection:
            Selection::Declared {
                operations,
                constructions,
                ..
            },
        ..
    } = &mut record.nodes[0]
    else {
        panic!("expected declared construction root");
    };
    (*operations, *constructions) = (0, 1);
    assert!(matches!(
        record.decode_construction(&decoding, &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    ));
}

#[test]
fn construction_records_reject_forged_shapes_and_bound_depth() {
    let root = DefinitionId::root(ModuleIdentity::single_file("construction-wire.kgr")).unwrap();
    let declaration = root.child(DefinitionKind::Trait, "Marker", 0).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "MarkerForI32", 0).unwrap();
    let encoding =
        PortableDefinitionTable::encode(&[declaration.clone(), implementation.clone()]).unwrap();
    let decoding = encoding.table.decode().unwrap();
    let requirement = ConstructionRequirement {
        receiver: Ty::builtin(BuiltinType::I32),
        interface: NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        },
    };
    let node = |children| Node::Construction {
        requirement: ConstructionRequirementRecord::encode(
            &requirement,
            &encoding,
            &Default::default(),
        )
        .unwrap(),
        selection: Selection::Declared {
            implementation: InterfaceTableApplicationRecord::encode(
                &InterfaceTableApplication {
                    key: implementation.clone().into(),
                    arguments: vec![],
                },
                &encoding,
                &Default::default(),
            )
            .unwrap(),
            operations: 0,
            constructions: children,
        },
    };
    for nodes in [vec![], vec![node(0), node(0)], vec![node(2), node(0)]] {
        assert!(matches!(
            EvidenceRecord { nodes }.decode_construction(&decoding, &Default::default()),
            Err(DefinitionReferenceError::InvalidContract)
        ));
    }
    for depth in [64, 65] {
        let nodes = (0..depth).map(|_| node(1)).chain([node(0)]).collect();
        let bytes = DefaultOptions::new()
            .with_fixint_encoding()
            .serialize(&EvidenceRecord { nodes })
            .unwrap();
        let record: EvidenceRecord = DefaultOptions::new()
            .with_fixint_encoding()
            .deserialize(&bytes)
            .unwrap();
        let decoded = record.decode_construction(&decoding, &Default::default());
        if depth == 64 {
            let decoded = decoded.unwrap();
            let mut ids = Vec::new();
            decoded
                .visit_definition_ids(
                    &mut |id| {
                        ids.push(id.clone());
                        Ok(())
                    },
                    &Default::default(),
                )
                .unwrap();
            let reencoding = PortableDefinitionTable::encode(&ids).unwrap();
            let record =
                EvidenceRecord::encode_construction(&decoded, &reencoding, &Default::default())
                    .unwrap();
            assert_eq!(
                DefaultOptions::new()
                    .with_fixint_encoding()
                    .serialize(&record)
                    .unwrap(),
                bytes
            );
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
