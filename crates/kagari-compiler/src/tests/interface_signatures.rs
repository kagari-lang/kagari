//! Boxing and dispatch share one closed associated output.

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::{
    verify::{VerifiedCompactProgram, VerifyError},
    word::Operands,
};
use kagari_exec::ids::FunctionRef;
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::tests::{
    common::{compact_from_mir, mir_ok, source_free_compact},
    standard,
};

const SOURCE: &str = include_str!("../../tests/fixtures/interface-signature-normalizations.kgr");

#[test]
fn applied_interface_associated_signatures_survive_the_artifact_boundary() {
    let cancel = Default::default();
    let mir = mir_ok(SOURCE);
    let product = source_free_compact(&mir, &cancel);
    let mut bodies = product
        .program()
        .functions
        .iter()
        .enumerate()
        .filter(|(_, body)| body.identity.declaration.name() == Some("read"));
    let (index, _) = bodies.next().expect("the boxed read body");
    assert!(bodies.next().is_none());
    let owner = FunctionRef::new(index);
    let call = product
        .instructions(owner)
        .unwrap()
        .iter()
        .find_map(|word| match word.operands {
            Operands::CallInterface { contract, .. } => product.interface_call(owner, contract),
            _ => None,
        })
        .expect("read dispatches through the boxed view");
    assert_eq!(call.interface.declaration.name(), Some("Producer"));
    let mut associated = call.interface.associated_types.iter();
    let (member, output) = associated.next().expect("the closed associated output");
    assert!(associated.next().is_none());
    assert_eq!(member.name(), Some("Item"));
    assert_eq!(
        output,
        &nominal(
            &product.program().modules[product.program().root.index()]
                .structures
                .iter()
                .filter_map(|ty| product.layout_definition(ty)?.structure())
                .find(|record| record.name() == Some("Item"))
                .unwrap()
                .declaration
        )
    );

    let program = standard::engine(&cancel).link(product, &cancel).unwrap();
    let main = program.bind::<(), i32>("main").unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .call_with_cancel(main, (), &cancel)
            .unwrap(),
        42
    );
}

fn nominal(declaration: &DefinitionId) -> Ty {
    Ty::structure(NominalTy {
        declaration: declaration.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    })
}

#[test]
fn call_uses_the_exact_closed_view_and_method_slot() {
    let program = compact_from_mir(&mir_ok(SOURCE));
    let root = &program.modules[program.root.index()];
    let foreign = DefinitionId::root(root.identity.clone())
        .and_then(|root| root.child(DefinitionKind::Struct, "Other", 0))
        .unwrap();
    let foreign = nominal(&foreign);
    for mutation in 0..3 {
        let mut forged = program.clone();
        let call = forged
            .functions
            .iter_mut()
            .flat_map(|body| &mut body.interface_calls)
            .find(|call| call.interface.declaration.name() == Some("Producer"))
            .unwrap();
        match mutation {
            0 => call.interface.associated_types.clear(),
            1 => *call.interface.associated_types.values_mut().next().unwrap() = foreign.clone(),
            2 => call.method_slot += 1,
            _ => unreachable!(),
        }
        let Err(VerifyError::InvalidProduct { .. }) =
            VerifiedCompactProgram::new(forged, &Default::default())
        else {
            panic!("invalid interface evidence was admitted for mutation {mutation}");
        };
    }
}

#[test]
fn closed_slot_layout_reaches_interfaces_in_generic_fields() {
    let mir = mir_ok(include_str!(
        "../../tests/fixtures/interface-slot-layout.kgr"
    ));
    let product = source_free_compact(&mir, &Default::default());
    let module = &product.program().modules[product.program().root.index()];
    let item = module
        .interfaces
        .iter()
        .find(|view| view.interface.declaration.name() == Some("Item"))
        .unwrap();
    assert_eq!(
        item.methods[0].signature.result,
        Ty::builtin(BuiltinType::I32)
    );
}

#[test]
fn coincident_applied_parents_have_one_concrete_edge() {
    let mir = mir_ok(include_str!(
        "../../tests/fixtures/interface-merged-parent.kgr"
    ));
    let product = source_free_compact(&mir, &Default::default());
    let module = &product.program().modules[product.program().root.index()];
    let child = module
        .interfaces
        .iter()
        .find(|view| view.interface.declaration.name() == Some("Child"))
        .unwrap();
    assert_eq!(child.parents.len(), 1);
    assert_eq!(child.parents[0].declaration.name(), Some("Parent"));
    assert_eq!(child.parents[0].arguments, [Ty::builtin(BuiltinType::I32)]);
    let cancel = Default::default();
    let program = standard::engine(&cancel).link(product, &cancel).unwrap();
    let main = program.bind::<(), i32>("main").unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .call_with_cancel(main, (), &cancel)
            .unwrap(),
        42
    );
}
