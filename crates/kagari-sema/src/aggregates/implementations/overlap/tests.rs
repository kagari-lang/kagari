use super::{Candidate, ImplementationSignature, ProviderCandidates, compare, overlap_head};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind, substitution::MAX_TYPE_DEPTH},
};

#[test]
fn overlap_buckets_keep_projection_and_over_budget_conflicts_in_source_order() {
    let root = DefinitionId::root(ModuleIdentity::root("test")).unwrap();
    let trait_id = root.child(DefinitionKind::Trait, "Marker", 0).unwrap();
    let member = trait_id
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    let interface = NominalTy {
        declaration: trait_id,
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    };
    let header = |receiver, interface: NominalTy| ImplementationSignature {
        id: root.child(DefinitionKind::Impl, "", 0).unwrap(),
        for_type: receiver,
        trait_type: interface,
        associated_type_families: Default::default(),
        generic_params: Vec::new(),
        bounds: Default::default(),
        methods: Default::default(),
        default_placements: Default::default(),
    };
    let int = Ty::builtin(BuiltinType::I32);
    let array = |item| Ty::array(Box::new(item));
    let oversized = (0..MAX_TYPE_DEPTH).fold(int.clone(), |item, _| array(item));
    let projection = Ty::new(TyKind::Projection {
        arguments: Vec::new(),
        receiver: Box::new(int.clone()),
        interface: Box::new(interface.clone()),
        member,
    });
    let left = [
        header(Ty::builtin(BuiltinType::Bool), interface.clone()),
        header(
            int.clone(),
            NominalTy {
                arguments: vec![oversized],
                ..interface.clone()
            },
        ),
        header(int.clone(), interface.clone()),
        header(array(int.clone()), interface.clone()),
    ];
    let right = [
        header(int, interface.clone()),
        header(Ty::builtin(BuiltinType::String), interface.clone()),
        header(projection, interface),
    ];
    let cancel = CancellationToken::default();
    assert!(overlap_head(&left[1], &cancel).unwrap().is_none());
    let left = provider(&left, &cancel);
    let right = provider(&right, &cancel);
    assert_eq!(
        compare(&left, &right, &cancel).unwrap(),
        [[1, 0], [2, 0], [1, 1], [0, 2], [1, 2], [2, 2], [3, 2]]
    );
}

fn provider<'a>(
    rows: &'a [ImplementationSignature],
    cancel: &CancellationToken,
) -> ProviderCandidates<'a> {
    let mut provider = ProviderCandidates::default();
    for implementation in rows {
        provider.push(Candidate {
            implementation,
            head: overlap_head(implementation, cancel).unwrap(),
            local_span: Default::default(),
            defining_span: None,
        });
    }
    provider
}
