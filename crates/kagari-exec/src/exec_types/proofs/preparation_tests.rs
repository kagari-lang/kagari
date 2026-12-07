//! Work accounting and deterministic interruption of structural preparation.
use super::*;
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};

thread_local! {
    static WORK: Cell<(usize, Option<usize>)> = const { Cell::new((0, None)) };
    static VIEW_VISITS: Cell<(usize, Option<usize>)> = const { Cell::new((0, None)) };
}

pub(super) fn record(cancel: &CancellationToken) {
    WORK.with(|work| count_visit(work, cancel));
}

pub(super) fn visit_view_record(cancel: &CancellationToken) {
    VIEW_VISITS.with(|work| count_visit(work, cancel));
}

fn count_visit(work: &Cell<(usize, Option<usize>)>, cancel: &CancellationToken) {
    let (count, stop) = work.get();
    work.set((count + 1, stop));
    if stop == Some(count + 1) {
        cancel.cancel();
    }
}

fn empty_module<'a>() -> ProofModule<'a> {
    ProofModule {
        implementations: vec![],
        enumerations: vec![],
        contracts: vec![],
        native_declarations: vec![],
    }
}

fn trait_def(name: &str) -> TraitDef {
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
fn shared_graph_resources_prepare_once_and_poll_during_admission() {
    let root = DefinitionId::root(ModuleIdentity::single_file("shared.kgr")).unwrap();
    let id = root.child(DefinitionKind::Trait, "Shared", 0).unwrap();
    let contract = trait_def("Shared");
    for count in [1, 8, 32] {
        WORK.set((0, None));
        let mut modules = (0..count).map(|_| empty_module()).collect::<Vec<_>>();
        for module in &mut modules {
            module.contracts.push((id.clone(), &contract));
        }
        let cancel = CancellationToken::default();
        let graph = resources::ProgramProofs::new(modules, &cancel).unwrap();
        for index in 0..count {
            let view = graph.view([0, index], &cancel).unwrap();
            assert_eq!(view.trait_contract(&id), Some(&contract));
        }
        assert_eq!(WORK.get().0, 1, "{count} dependent views");
    }
    // Interrupt after structural work has started, not just at admission entry.
    // Distinct valid declaration IDs reach multiple structural records.
    WORK.set((0, Some(2)));
    let cancel = CancellationToken::default();
    let mut module = empty_module();
    module.contracts = (0..32)
        .map(|index| {
            let id = root
                .child(DefinitionKind::Trait, &format!("Trait{index}"), 0)
                .unwrap();
            (id, &contract)
        })
        .collect();
    let result = resources::ProgramProofs::new(vec![module], &cancel);
    assert!(matches!(result, Err(TypeTransformError::Cancelled)));
    assert_eq!(WORK.get().0, 2);
    WORK.set((0, None));
}

#[test]
fn proof_view_work_scales_with_visible_module_records() {
    const MODULES: usize = 120;
    // Module zero is the root; it can see all modules. Other modules are
    // isolated or have one shared provider. The same ABI can be carried twice.
    let cancel = CancellationToken::default();
    let names: Vec<_> = (0..MODULES).map(|i| format!("Trait{i}")).collect();
    let contracts: Vec<_> = names.iter().map(|name| trait_def(name)).collect();
    let ids: Vec<_> = names
        .iter()
        .map(|name| {
            DefinitionId::root(ModuleIdentity::single_file(name))
                .unwrap()
                .child(DefinitionKind::Trait, name, 0)
                .unwrap()
        })
        .collect();
    let mut modules: Vec<_> = ids
        .iter()
        .cloned()
        .zip(&contracts)
        .map(|record| ProofModule {
            contracts: vec![record],
            ..empty_module()
        })
        .collect();
    modules[1].contracts.push((ids[2].clone(), &contracts[2]));
    let proofs = ProgramProofs::new(modules, &cancel).unwrap();
    let run = |shared_provider| {
        VIEW_VISITS.set((0, None));
        let mut charged = 0;
        for module in 0..MODULES {
            let scope: Vec<_> = if module == 0 {
                (0..MODULES).collect()
            } else if module > 1 && shared_provider {
                vec![module, 1]
            } else {
                vec![module]
            };
            charged += scope
                .iter()
                .map(|&visible| proofs.module_view_work(visible).unwrap())
                .sum::<usize>();
            let view = proofs.view(scope, &cancel).unwrap();
            assert_eq!(view.trait_contract(&ids[module]), Some(&contracts[module]));
            if module != 0 {
                assert_eq!(view.trait_contract(&ids[0]), None);
                assert_eq!(
                    view.trait_contract(&ids[2]),
                    (module <= 2 || shared_provider).then_some(&contracts[2]),
                );
            }
        }
        (VIEW_VISITS.get().0, charged)
    };
    // Root plus isolated slots, then add 118 edges to the two-record provider.
    assert_eq!(run(false), (241, 480));
    assert_eq!(run(true), (477, 834));
    assert!(matches!(
        proofs.view([MODULES], &cancel),
        Err(TypeTransformError::InvalidContract)
    ));
    VIEW_VISITS.set((0, Some(2)));
    assert!(matches!(
        proofs.view(0..MODULES, &cancel),
        Err(TypeTransformError::Cancelled)
    ));
    assert_eq!(VIEW_VISITS.get().0, 2);
    VIEW_VISITS.set((0, None));
}
