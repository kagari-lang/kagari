use super::{InterfaceLink, SlotPlan, StagedProgram};
use crate::code::tests::empty_product;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{
        CompactVTable, ModuleRef,
        contract::{Row, Table, View, nominal},
    },
    verify::VerifiedCompactProgram,
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

#[test]
fn patch_alias_and_new_child_reuse_the_installed_parent_without_copying_other_rows() {
    let cancel = CancellationToken::default();
    let mut program = empty_product("interface-links");
    let owner = &mut program.modules[0];
    let root = DefinitionId::root(owner.identity.clone()).unwrap();
    let [cold, parent, child] = ["Cold", "Parent", "Child"]
        .map(|name| nominal(&root.child(DefinitionKind::Trait, name, 0).unwrap(), &[]));
    for interface in [&cold, &parent, &child] {
        owner.interfaces.push(View {
            interface: interface.clone(),
            access: Visibility::Public,
            parents: if interface == &child {
                vec![parent.clone()]
            } else {
                vec![]
            },
            methods: vec![],
        });
    }
    let definition = |view, parents| {
        CompactVTable::Definition(Table {
            receiver: Ty::builtin(BuiltinType::I32),
            view,
            access: Visibility::Public,
            targets: vec![],
            parents,
        })
    };
    owner.vtables = vec![
        definition(cold.clone(), vec![]),
        definition(parent.clone(), vec![]),
    ];
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let base = StagedProgram::link(verified, &cancel).unwrap();
    let installed = &base.reload.interface_slots;

    // An independently checked slice supplies a forward alias, a new
    // zero-method definition and its already installed parent descriptor.
    let owner = &mut program.modules[0];
    owner.interfaces.remove(0);
    let supplier = Row::new(ModuleRef::new(0), 2);
    owner.vtables = vec![
        CompactVTable::Alias(supplier),
        definition(child.clone(), vec![supplier]),
        definition(parent.clone(), vec![]),
    ];
    let parts = VerifiedCompactProgram::new(program, &cancel)
        .unwrap()
        .into_parts();
    let functions = SlotPlan::new(&parts.program, None, &cancel).unwrap();
    let modules = &parts.program.modules;
    let mut link =
        InterfaceLink::patch(modules, &parts.vtable_abis, &base, &functions, &cancel).unwrap();
    let ids = [0, 1, 2].map(|row| link.table(0, row));
    assert_eq!(ids, [1, 2, 1]);
    let appended = link.resolve_patch(modules, &[], &cancel).unwrap();
    let [added] = &*appended.applications else {
        panic!("only the child is new")
    };
    assert_eq!(added.view, installed.views[&child]);
    assert_eq!(&*added.ancestors, &[1]);
    let touched = link.finish();
    assert_eq!(touched.views[&parent], installed.views[&parent]);
    assert!(!touched.views.contains_key(&cold));
    assert_eq!(touched.applications.len(), 2);
}
