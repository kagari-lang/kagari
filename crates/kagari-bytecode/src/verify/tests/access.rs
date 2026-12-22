//! M1 lookup and access across declared dependency edges.

use super::{call, call_fixture, check, emit, fixture, with_origin};
use crate::{
    patch::{Operands as PatchOperands, Reference},
    program::{
        CompactTarget, CompactVTable, ModuleRef,
        contract::{BodyRole, Export, ExportTarget, Row, Table, View, nominal},
        sections::Reload,
    },
    verify::{Rule, VerifyError, decode_body, verify_patch},
    word::{Opcode, Operands},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::{assert_matches, collections::HashSet, slice, sync::Arc};

#[test]
fn direct_call_checks_dependency_visibility_and_sync_body_kind() {
    let mut program = call_fixture();
    let body = &mut program.functions[0];
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    call(body, 0);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    let mut provider = program.modules[0].clone();
    provider.identity = ModuleIdentity::single_file("provider");
    program.functions[1].identity.declaration = DefinitionId::root(provider.identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "callee", 0)
        .unwrap();
    program.modules.push(provider);
    // Both modules are installed, but only the root can initially see the provider.
    let mut root = program.modules[0].clone();
    root.identity = ModuleIdentity::single_file("root");
    root.dependencies = vec![ModuleRef::new(0), ModuleRef::new(1)];
    program.root = ModuleRef::new(2);
    program.modules.push(root);
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "direct call target dependency",
            ..
        })
    );

    program.modules[0].dependencies.push(ModuleRef::new(1));
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "direct call target visibility",
            ..
        })
    );

    program.functions[1].access = Visibility::Public;
    assert!(check(&program).is_ok());
    let mut patch = program.clone();
    program.functions[1].role = BodyRole::Resume;
    program.functions[1].access = Visibility::Private;
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "direct call requires an ordinary body",
            ..
        })
    );

    // P3 supplies just the caller. The root is absent and the importer
    // must still have a direct edge to the installed ordinary contract.
    patch.modules.pop();
    patch.modules[0].dependencies.clear();
    patch.reload = Some(Reload::default());
    let installed = patch.functions.pop().unwrap();
    let references = [Reference {
        owner: ModuleRef::new(1),
        identity: installed.identity,
        access: installed.access,
        signature: installed.signature,
    }];
    let cancel = CancellationToken::default();
    let code = decode_body(&patch.functions[0], &cancel).unwrap();
    let mut facts = PatchOperands {
        imports_by_owner: vec![Arc::default(), Arc::default()],
        ..Default::default()
    };
    let admit = |facts: &PatchOperands| {
        verify_patch(
            patch.clone(),
            &references,
            facts,
            vec![code.clone()],
            Default::default(),
            &cancel,
        )
    };
    assert_matches!(
        admit(&facts),
        Err(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "direct call target dependency",
            ..
        })
    );
    // The selection is directional and belongs only to this draft.
    let selected = [vec![ModuleRef::new(1)], vec![]];
    facts.selected = &selected;
    assert_eq!(
        admit(&facts).unwrap().into_parts().decoded,
        slice::from_ref(&code)
    );
    let reversed = [vec![], vec![ModuleRef::new(0)]];
    facts.selected = &reversed;
    assert_matches!(
        admit(&facts),
        Err(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "direct call target dependency",
            ..
        })
    );
    facts.selected = &[];
    facts.imports_by_owner[0] = Arc::new(HashSet::from([patch.modules[1].identity.clone()]));
    assert_eq!(admit(&facts).unwrap().into_parts().decoded, [code]);
}

#[test]
fn member_lookup_has_one_destination_across_module_namespaces() {
    let mut program = call_fixture();
    emit(
        &mut program.functions[0],
        Opcode::ReturnUnit,
        Operands::None,
    );
    let mut provider = program.modules[0].clone();
    provider.identity = ModuleIdentity::single_file("provider");
    program.functions[1].identity.declaration = DefinitionId::root(provider.identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "second", 0)
        .unwrap();
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(provider);
    for (index, module) in program.modules.iter_mut().enumerate() {
        program.functions[index].access = Visibility::Public;
        module.exports.push(Export {
            name: "convert".into(),
            target: ExportTarget::Member {
                receiver: Ty::builtin(BuiltinType::I32),
                arguments: vec![],
                has_receiver: true,
                target: CompactTarget::Function(FunctionRef::new(index)),
            },
        });
    }
    assert_matches!(
        check(&program),
        Err(VerifyError::InvalidProduct {
            reason: "ambiguous or empty public export",
            ..
        })
    );
    program.modules[1].exports[0].name = "other".into();
    assert!(check(&program).is_ok());
}

#[test]
fn a_public_table_alias_cannot_grant_a_private_view() {
    let mut program = fixture(&[BuiltinType::I32], &[], BuiltinType::Unit);
    let mut supplier = program.modules[0].clone();
    supplier.identity = ModuleIdentity::single_file("supplier");
    let owner = DefinitionId::root(supplier.identity.clone()).unwrap();
    let supplier_id = ModuleRef::new(1);
    let body = &mut program.functions[0];
    let mut parents = Vec::new();
    let mut rows = Vec::new();
    for name in ["Parent", "Child"] {
        let id = owner.child(DefinitionKind::Trait, name, 0).unwrap();
        let view = nominal(&id, &[]);
        supplier.interfaces.push(View {
            interface: view.clone(),
            access: Visibility::Public,
            parents,
            methods: vec![],
        });
        supplier.vtables.push(CompactVTable::Definition(Table {
            access: Visibility::Public,
            receiver: Ty::builtin(BuiltinType::I32),
            view: view.clone(),
            parents: rows,
            targets: vec![],
        }));
        body.refs.push(SlotType::Value(Ty::interface(view.clone())));
        parents = vec![view];
        rows = vec![Row::new(supplier_id, 0)];
    }
    program.modules.push(supplier);
    program.modules[0].dependencies.push(supplier_id);
    program.modules[0]
        .vtables
        .push(CompactVTable::Alias(Row::new(supplier_id, 1)));
    let make = emit(
        body,
        Opcode::MakeInterface,
        Operands::MakeInterface {
            dst: 1,
            receiver: 0,
            bank: SlotBank::Scalar,
            table: 0,
        },
    );
    let upcast = emit(body, Opcode::UpcastInterface, Operands::Ab { a: 0, b: 1 });
    emit(body, Opcode::ReturnUnit, Operands::None);
    assert!(check(&program).is_ok());
    for (index, pc) in [(0, upcast), (1, make)] {
        program.modules[1].interfaces[index].access = Visibility::Private;
        assert_matches!(
            check(&program),
            Err(VerifyError::InvalidProduct {
                rule: Rule::Link,
                site,
                reason: "interface view access",
            }) if site.pc == Some(pc)
        );
        program.modules[1].interfaces[index].access = Visibility::Public;
    }
}
