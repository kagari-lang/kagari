//! Boxed interface member signatures carry exact associated type authority.

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::{
    verify::{VerifiedCompactProgram, VerifyError},
    word::Operands,
};
use kagari_exec::{call_contracts::interface::TypeNormalization, ids::FunctionRef};
use kagari_types::ty::{NominalTy, Ty};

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
fn associated_outputs_reject_missing_authority_and_forged_normalizations() {
    let program = compact_from_mir(&mir_ok(SOURCE));
    let root = &program.modules[program.root.index()];
    let other = root
        .contract
        .public_items
        .iter()
        .find(|item| item.name() == "Other")
        .unwrap();
    let foreign = DefinitionId::root(root.identity.clone())
        .and_then(|root| root.child(DefinitionKind::Struct, other.name(), 0))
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
            2 => {
                let source = call
                    .interface
                    .associated_types
                    .values()
                    .next()
                    .unwrap()
                    .clone();
                call.normalizations.push(TypeNormalization {
                    source,
                    result: foreign.clone(),
                });
            }
            _ => unreachable!(),
        }
        let Err(VerifyError::InvalidProduct(_)) =
            VerifiedCompactProgram::new(forged, &Default::default())
        else {
            panic!("invalid interface evidence was admitted for mutation {mutation}");
        };
    }
}
