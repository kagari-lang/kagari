use super::impl_headers_overlap;
use crate::{
    range::RangeKind,
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
    },
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use std::slice::from_ref;

fn int() -> Ty {
    Ty::builtin(BuiltinType::I32)
}

fn boolean() -> Ty {
    Ty::builtin(BuiltinType::Bool)
}

fn definitions() -> (DefinitionId, DefinitionId) {
    let root = DefinitionId::root(ModuleIdentity::single_file("overlap.kgr")).unwrap();
    let interface = root.child(DefinitionKind::Trait, "Traits", 0).unwrap();
    let item = interface
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    (interface, item)
}

fn parameter(owner: &DefinitionId, position: usize) -> Ty {
    Ty::parameter(GenericParam {
        owner: owner.into(),
        position,
    })
}

fn check(left: (&Ty, &[Ty]), right: (&Ty, &[Ty]), expected: bool) {
    for ((a, args), (b, other)) in [(left, right), (right, left)] {
        assert_eq!(impl_headers_overlap(a, args, b, other), expected);
    }
}

#[test]
fn impl_headers_overlap_scopes_and_shares_nested_bindings() {
    let (owner, other) = definitions();
    let t = parameter(&owner, 0);
    // The same ID on opposite sides can denote different concrete types.
    check((&t, &[boolean()]), (&int(), from_ref(&t)), true);
    check((&t, from_ref(&t)), (&int(), &[boolean()]), false);
    check(
        (&t, &[parameter(&owner, 1), parameter(&other, 0)]),
        (&int(), &[boolean(), boolean()]),
        true,
    );

    // Left T = Array<right T>; both later arguments constrain the element.
    let array = Ty::array(Box::new(t.clone()));
    let ints = Ty::array(Box::new(int()));
    let repeated = [t.clone(), int()];
    check((&t, &repeated), (&array, &[ints.clone(), t.clone()]), true);
    check(
        (&t, &[t.clone(), boolean()]),
        (&array, &[ints, t.clone()]),
        false,
    );
}

#[test]
fn impl_headers_overlap_distinguishes_rigid_structure() {
    let (declaration, item) = definitions();
    let t = parameter(&declaration, 0);
    let nominal = NominalTy {
        declaration,
        arguments: vec![t.clone()],
        associated_types: Default::default(),
    };
    check((&int(), &[]), (&int(), from_ref(&t)), false);
    check(
        (&Ty::host(item.clone()), &[]),
        (&Ty::self_type(item.clone()), &[]),
        false,
    );
    check(
        (&Ty::structure(nominal.clone()), &[]),
        (&Ty::native_object(nominal.clone()), &[]),
        false,
    );
    check(
        (&Ty::enumeration(nominal.clone()), &[]),
        (
            &Ty::enumeration(NominalTy {
                declaration: item.clone(),
                ..nominal.clone()
            }),
            &[],
        ),
        false,
    );
    let trait_ty = |output| {
        Ty::interface(NominalTy {
            associated_types: [(item.clone(), output)].into(),
            ..nominal.clone()
        })
    };
    check(
        (&trait_ty(t.clone()), &[boolean()]),
        (&trait_ty(int()), from_ref(&t)),
        false,
    );
    check(
        (&trait_ty(int()), &[]),
        (&Ty::interface(nominal.clone()), &[]),
        false,
    );
    let function = |param, result| {
        Ty::new(TyKind::Function {
            params: vec![param],
            result: Box::new(result),
        })
    };
    check(
        (&function(t.clone(), t.clone()), &[]),
        (&function(int(), boolean()), &[]),
        false,
    );
    check(
        (&Ty::range(Box::new(t.clone()), RangeKind::From), &[]),
        (&Ty::range(Box::new(int()), RangeKind::To), &[]),
        false,
    );
    check((&Ty::tuple(vec![t]), &[]), (&Ty::tuple(vec![]), &[]), false);
}

#[test]
fn impl_headers_overlap_keeps_projection_uncertainty_local() {
    let (declaration, member) = definitions();
    let t = parameter(&declaration, 0);
    let projection = Ty::new(TyKind::Projection {
        arguments: vec![],
        receiver: Box::new(t.clone()),
        interface: Box::new(NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        }),
        member,
    });
    check((&projection, &[]), (&int(), &[]), true);
    check(
        (&t, &[t.clone(), t.clone()]),
        (&projection, &[int(), boolean()]),
        false,
    );
}

#[test]
fn impl_headers_overlap_bounds_recursive_equations_and_input_size() {
    let (owner, _) = definitions();
    let t = parameter(&owner, 0);
    let array = Ty::array(Box::new(t.clone()));
    // X = Array<Y>, Y = Array<X>. Rechecking X must terminate conservatively.
    check(
        (&t, &[array.clone(), t.clone()]),
        (&array, &[t.clone(), array.clone()]),
        true,
    );
    let deep = (0..MAX_TYPE_DEPTH).fold(int(), |item, _| Ty::array(Box::new(item)));
    check((&deep, &[]), (&boolean(), &[]), true);
    let many = vec![int(); MAX_TYPE_NODES];
    check((&int(), &many), (&boolean(), &many), true);
}
