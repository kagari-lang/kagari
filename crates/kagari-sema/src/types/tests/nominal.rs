use crate::types::{TyExt, *};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_hir::collections::HashSet;
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

fn definition(module: &str, kind: DefinitionKind) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::single_file(module)).unwrap();
    root.child(kind, "Item", 0).unwrap()
}

#[test]
fn nominal_identity_includes_kind_declaration_and_ordered_type_arguments() {
    let owner = definition("left.kgr", DefinitionKind::Struct);
    let integer = Ty::builtin(BuiltinType::I32);
    let boolean = Ty::builtin(BuiltinType::Bool);
    let a = NominalTy {
        associated_types: Default::default(),
        declaration: owner.clone(),
        arguments: vec![integer.clone(), boolean.clone()],
    };
    let reversed = NominalTy {
        associated_types: Default::default(),
        declaration: owner.clone(),
        arguments: vec![boolean, integer],
    };
    let foreign = NominalTy {
        associated_types: Default::default(),
        declaration: definition("right.kgr", DefinitionKind::Struct),
        arguments: a.arguments.clone(),
    };
    let bare = NominalTy {
        associated_types: Default::default(),
        declaration: owner,
        arguments: Vec::new(),
    };
    let types = [
        Ty::structure(a.clone()),
        Ty::enumeration(a.clone()),
        Ty::interface(a.clone()),
        Ty::structure(reversed),
        Ty::structure(foreign),
        Ty::structure(bare),
    ];
    let set = types.iter().cloned().collect::<HashSet<_>>();
    assert_eq!(set.len(), types.len());
    assert_eq!(Ty::structure(a).display_name(), "Item<i32, bool>");
    assert!(types.iter().all(Ty::is_concrete));
}

#[test]
fn substitution_preserves_nominal_owners_and_only_replaces_the_selected_binder_layer() {
    let owner = definition("owner.kgr", DefinitionKind::Struct);
    let parameter = NamedGenericParam {
        identity: GenericParam {
            owner: (&owner).into(),
            position: 0,
        },
        name: "T".into(),
    };
    let foreign = NamedGenericParam {
        identity: GenericParam {
            owner: definition("other.kgr", DefinitionKind::Function).into(),
            position: 0,
        },
        name: "T".into(),
    };
    let inner = Ty::enumeration(NominalTy {
        associated_types: Default::default(),
        declaration: definition("inner.kgr", DefinitionKind::Enum),
        arguments: vec![parameter.as_type(), foreign.as_type()],
    });
    for make in [
        Ty::native_object,
        Ty::structure,
        Ty::enumeration,
        Ty::interface,
    ] {
        let template = make(NominalTy {
            associated_types: Default::default(),
            declaration: owner.clone(),
            arguments: vec![Ty::array(Box::new(inner.clone()))],
        });
        assert!(!template.is_concrete());
        assert!(!template.is_unresolved());
        let substitution = [
            (parameter.clone(), foreign.as_type()),
            (foreign.clone(), Ty::builtin(BuiltinType::I32)),
        ]
        .into_iter()
        .collect();
        let once = template.substitute(&substitution);
        assert!(!once.is_concrete());
        assert_eq!(
            once.display_with(&|binder| {
                (&foreign.identity == binder).then_some(foreign.name.as_str())
            }),
            "Item<[Item<T, i32>]>"
        );
        let twice = once.substitute(&substitution);
        assert!(twice.is_concrete());
        assert_eq!(twice.display_name(), "Item<[Item<i32, i32>]>");
        let substituted_error =
            template.substitute(&[(parameter.clone(), Ty::error())].into_iter().collect());
        assert!(substituted_error.is_unresolved());
        // The error in the first member does not hide the independent mismatch
        // between the foreign binder and i32 in the second member.
        assert!(substituted_error.conflicts_with(&twice));
    }
}

#[test]
fn self_substitution_reaches_nested_nominal_arguments_without_replacing_foreign_self() {
    let owner = definition("owner.kgr", DefinitionKind::Trait);
    let foreign = definition("other.kgr", DefinitionKind::Trait);
    let template = Ty::structure(NominalTy {
        associated_types: Default::default(),
        declaration: definition("box.kgr", DefinitionKind::Struct),
        arguments: vec![
            Ty::self_type(owner.clone()),
            Ty::interface(NominalTy {
                associated_types: Default::default(),
                declaration: foreign.clone(),
                arguments: vec![Ty::self_type(foreign)],
            }),
        ],
    });
    assert_eq!(
        template
            .with_self(&owner, &Ty::builtin(BuiltinType::I32))
            .display_name(),
        "Item<i32, Item<Self>>"
    );
}

#[test]
fn substitution_walks_deep_templates_and_copies_deep_replacements_without_recursion() {
    let parameter = NamedGenericParam {
        identity: GenericParam {
            owner: definition("deep.kgr", DefinitionKind::Function).into(),
            position: 0,
        },
        name: "T".into(),
    };
    let mut template = parameter.as_type();
    let mut replacement = parameter.as_type();
    for _ in 0..10_000 {
        template = Ty::array(Box::new(template));
        replacement = Ty::array(Box::new(replacement));
    }
    let mut substitution: TypeSubstitution =
        [(parameter.clone(), replacement)].into_iter().collect();
    let result = template.substitute(&substitution);
    // Consume iteratively too: this test exercises substitution, not Rust's
    // recursive derived Clone, equality, or destructor for arbitrarily deep types.
    fn consume(mut ty: Ty, depth: usize, parameter: &NamedGenericParam) {
        for _ in 0..depth {
            let TyKind::Array(inner) = ty.into_kind() else {
                panic!("missing array layer")
            };
            ty = *inner;
        }
        assert_eq!(ty, parameter.as_type());
    }
    consume(result, 20_000, &parameter);
    consume(template, 10_000, &parameter);
    for (_, replacement) in substitution.drain() {
        consume(replacement, 10_000, &parameter);
    }
}

#[test]
fn self_substitution_copies_deep_replacements_once_and_preserves_foreign_owners() {
    let owner = definition("owner.kgr", DefinitionKind::Trait);
    let foreign = definition("foreign.kgr", DefinitionKind::Trait);
    let mut template = Ty::self_type(owner.clone());
    let mut replacement = Ty::self_type(owner.clone());
    for _ in 0..10_000 {
        template = Ty::array(Box::new(template));
        replacement = Ty::array(Box::new(replacement));
    }
    let result = template.with_self(&owner, &replacement);
    fn consume(mut ty: Ty, depth: usize, owner: &DefinitionId) {
        for _ in 0..depth {
            let TyKind::Array(inner) = ty.into_kind() else {
                panic!("missing array layer")
            };
            ty = *inner;
        }
        assert_eq!(ty, Ty::self_type(owner.clone()));
    }
    consume(result, 20_000, &owner);
    consume(template, 10_000, &owner);
    let foreign_result = Ty::self_type(foreign.clone()).with_self(&owner, &replacement);
    assert_eq!(foreign_result, Ty::self_type(foreign));
    consume(replacement, 10_000, &owner);
}

#[test]
fn semantic_type_predicates_walk_deep_constructed_types_without_recursion() {
    let mut resolved = Ty::builtin(BuiltinType::I32);
    let mut unresolved = Ty::error();
    let mut comparable = Ty::builtin(BuiltinType::I32);
    let mut incomparable = Ty::host(definition("host.kgr", DefinitionKind::HostType));
    for _ in 0..10_000 {
        resolved = Ty::array(Box::new(resolved));
        unresolved = Ty::array(Box::new(unresolved));
        comparable = Ty::tuple(vec![comparable]);
        incomparable = Ty::tuple(vec![incomparable]);
    }
    assert!(resolved.is_concrete());
    assert!(!resolved.is_unresolved());
    assert!(!unresolved.is_concrete());
    assert!(unresolved.is_unresolved());
    let resolved_name = resolved.display_name();
    assert_eq!(resolved_name.len(), 20_003);
    assert!(resolved_name.starts_with("[["));
    assert!(resolved_name.ends_with("]]"));
    let comparable_name = comparable.display_name();
    assert_eq!(comparable_name.len(), 30_003);
    assert_eq!(
        comparable_name,
        format!("{}i32{}", "(".repeat(10_000), ",)".repeat(10_000))
    );

    for mut ty in [resolved, unresolved] {
        for _ in 0..10_000 {
            let TyKind::Array(inner) = ty.into_kind() else {
                panic!("missing array layer")
            };
            ty = *inner;
        }
    }
    for mut ty in [comparable, incomparable] {
        for _ in 0..10_000 {
            let TyKind::Tuple(mut items) = ty.into_kind() else {
                panic!("missing tuple layer")
            };
            ty = items.pop().unwrap();
        }
    }
}
