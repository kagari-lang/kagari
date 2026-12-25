use super::{
    CandidateReads, CatalogView, ImplementationSignature, MemberRef, PoolRange, type_head,
};
use crate::{
    aggregates::{AggregateCatalog, CatalogBuilder},
    types::NamedGenericParam,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};
use std::{mem::size_of, slice};

fn id(module: &str, kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(ModuleIdentity::root(module))
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

fn nominal(declaration: DefinitionId) -> NominalTy {
    NominalTy {
        declaration,
        arguments: Vec::new(),
        associated_types: Default::default(),
    }
}

fn implementation(
    id: DefinitionId,
    interface: &NominalTy,
    for_type: Ty,
) -> ImplementationSignature {
    ImplementationSignature {
        id,
        trait_type: interface.clone(),
        for_type,
        associated_type_families: Default::default(),
        generic_params: Vec::new(),
        bounds: Default::default(),
        methods: Default::default(),
        default_placements: Default::default(),
    }
}

fn snapshot(
    implementations: impl IntoIterator<Item = ImplementationSignature>,
    modules: impl IntoIterator<Item = ModuleIdentity>,
    cancel: &CancellationToken,
) -> AggregateCatalog {
    let mut builder = CatalogBuilder {
        module_ids: modules.into_iter().collect(),
        ..Default::default()
    };
    for item in implementations {
        let id = item.id.clone();
        let module = id.module().clone();
        builder.module_ids.insert(module.clone());
        builder
            .modules
            .entry(module)
            .or_default()
            .implementations
            .insert(id, item);
    }
    builder.finish_standalone(cancel).unwrap()
}

#[test]
fn candidate_buckets_merge_wildcard_and_exact_in_canonical_order() {
    assert_eq!(size_of::<MemberRef<ImplementationSignature>>(), 8);
    assert_eq!(size_of::<PoolRange>(), 8);
    let required = nominal(id("trait", DefinitionKind::Trait, "Marker"));
    let foreign = nominal(id("trait", DefinitionKind::Trait, "Foreign"));
    let [a, b, c, d, e, f] =
        ["a", "b", "c", "d", "e", "f"].map(|module| id(module, DefinitionKind::Impl, ""));
    let int = Ty::builtin(BuiltinType::I32);
    let model = nominal(id("model", DefinitionKind::Struct, "Entry"));
    let parameter = |owner: &DefinitionId| NamedGenericParam {
        identity: GenericParam {
            owner: owner.into(),
            position: 0,
        },
        name: "T".into(),
    };
    let open = parameter(&b).as_type();
    let mut blanket = implementation(b.clone(), &required, open.clone());
    blanket.generic_params.push(parameter(&b));
    let array = |ty| Ty::array(Box::new(ty));
    let mut generic = implementation(f.clone(), &foreign, array(parameter(&f).as_type()));
    generic.generic_params.push(parameter(&f));
    let cancel = CancellationToken::default();
    let catalog = snapshot(
        [
            generic,
            implementation(e.clone(), &foreign, int.clone()),
            implementation(d.clone(), &required, int.clone()),
            implementation(c.clone(), &required, Ty::structure(model.clone())),
            blanket,
            implementation(a.clone(), &required, int.clone()),
        ],
        [],
        &cancel,
    );
    let view = catalog.scope(&cancel).unwrap();
    let discover = |view: &CatalogView<'_>, receiver: &Ty| {
        view.receiver_implementations(receiver, &cancel)
            .map(|candidate| candidate.unwrap().id.clone())
            .collect::<Vec<_>>()
    };
    // A cross-trait lookup visits only the blanket and the generic array
    // header. The ordinary solver still has to instantiate both of them.
    let integers = array(int.clone());
    assert_eq!(view.implementations().count(), 6);
    assert_eq!(discover(&view, &integers), [b.clone(), f]);
    assert_eq!(discover(&view, &open), slice::from_ref(&b));
    assert_eq!(discover(&view, &int), [a.clone(), b.clone(), d.clone(), e]);
    view.reads.replace(Some(CandidateReads::default()));
    assert_eq!(
        view.declared_interfaces(&integers, None, &Default::default(), None, &cancel)
            .unwrap(),
        [required.clone(), foreign]
    );
    // A new trait can add a result even if its identity was never read.
    assert!(view.reads.take().is_none());

    let select = |view: &CatalogView<'_>, receiver: &Ty| {
        view.implementation_candidates(&required, receiver, &cancel)
            .map(|candidate| candidate.unwrap().id.clone())
            .collect::<Vec<_>>()
    };
    // An exact declaration search excludes the wildcard even when it
    // could apply, without changing the ordinary solver's merged candidates.
    assert_eq!(
        discover(&view, &Ty::structure(model.clone())),
        [b.clone(), c.clone()]
    );
    let declared = |view: &CatalogView<'_>| {
        view.declared_receiver_implementations(&model.declaration, &cancel)
            .map(|candidate| candidate.unwrap().id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(declared(&view), slice::from_ref(&c));

    let mut changes = CandidateReads::default();
    changes.changed(view.implementation_signature(&c).unwrap());
    view.reads.replace(Some(CandidateReads::default()));
    assert_eq!(select(&view, &int), [a.clone(), b.clone(), d.clone()]);
    let exact = view.reads.take().unwrap();
    assert!(!exact.affected(&changes, &cancel).unwrap());
    view.reads.replace(Some(CandidateReads::default()));
    assert_eq!(select(&view, &open), [a, b.clone(), c, d.clone()]);
    assert!(
        view.reads
            .take()
            .unwrap()
            .affected(&changes, &cancel)
            .unwrap()
    );
    changes.changed(view.implementation_signature(&b).unwrap());
    assert!(exact.affected(&changes, &cancel).unwrap());
    let selected = catalog.for_module(d.module(), &cancel).unwrap();
    let selected = selected.scope(&cancel).unwrap();
    assert_eq!(discover(&selected, &int), slice::from_ref(&d));
    assert_eq!(select(&selected, &int), [d]);
    assert!(declared(&selected).is_empty());
}

#[test]
fn candidate_skips_poll_cancellation_before_dereferencing_hidden_rows() {
    let required = nominal(id("trait", DefinitionKind::Trait, "Marker"));
    let receiver = Ty::builtin(BuiltinType::I32);
    let root = ModuleIdentity::root("viewer");
    let cancel = CancellationToken::default();
    let catalog = snapshot(
        ["a", "b", "c"].map(|module| {
            implementation(
                id(module, DefinitionKind::Impl, ""),
                &required,
                receiver.clone(),
            )
        }),
        [root.clone()],
        &cancel,
    );
    let selected = catalog.for_module(&root, &cancel).unwrap();
    let view = selected.scope(&cancel).unwrap();
    assert!(
        view.implementation_candidates(&required, &receiver, &cancel)
            .next()
            .is_none()
    );

    let mut polls = 0;
    {
        let indexes = &view.indexes.candidates;
        let mut candidates = indexes.trait_candidates(
            &required.declaration,
            type_head(&receiver),
            None,
            &view.filter,
            || {
                polls += 1;
                if polls == 2 {
                    cancel.cancel();
                }
                cancel.check()
            },
        );
        assert!(matches!(candidates.next(), Some(Err(Cancelled))));
        assert!(candidates.next().is_none());
    }
    assert_eq!(polls, 2);

    // Raw header lookup uses an exact head; overlap validation scans all heads.
    // Neither scan may treat an all-hidden cancelled bucket as an ordinary miss.
    for head in [Some(&receiver), None] {
        let mut candidates = view.trait_implementations(&required.declaration, head, &cancel);
        assert!(matches!(candidates.next(), Some(Err(Cancelled))));
        assert!(candidates.next().is_none());
    }
    let mut candidates = view.receiver_implementations(&receiver, &cancel);
    assert!(matches!(candidates.next(), Some(Err(Cancelled))));
    assert!(candidates.next().is_none());
}

#[test]
fn failed_trait_receiver_canonicalization_keeps_other_raw_heads_eligible() {
    let required = nominal(id("trait", DefinitionKind::Trait, "Marker"));
    let candidate = Ty::interface(nominal(id("trait", DefinitionKind::Trait, "UnavailableA")));
    let receiver = Ty::interface(nominal(id("trait", DefinitionKind::Trait, "UnavailableB")));
    let cancel = CancellationToken::default();
    let key = id("impl", DefinitionKind::Impl, "");
    let catalog = snapshot(
        [implementation(key.clone(), &required, candidate)],
        [],
        &cancel,
    );
    let view = catalog.scope(&cancel).unwrap();
    assert_eq!(view.canonical_value_type(&receiver), Ty::error());
    assert_eq!(
        view.implementation_candidates(&required, &receiver, &cancel)
            .next()
            .unwrap()
            .unwrap()
            .id,
        key
    );
}
