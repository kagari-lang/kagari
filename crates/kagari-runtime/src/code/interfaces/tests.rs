use super::{ChangedFacts, Dependency, InterfaceLink, Published};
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
use std::ptr;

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
    let base = Published::link(verified, &cancel).unwrap();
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
    let modules = &parts.program.modules;
    let mut link = InterfaceLink::patch(modules, &parts.vtable_abis, &base, &[], &cancel).unwrap();
    let ids = [0, 1, 2].map(|row| link.table(0, row));
    assert_eq!(ids, [1, 2, 1]);
    let resolved = link.resolve(&[], &cancel).unwrap();
    let mut changes = ChangedFacts::default();
    resolved
        .changed_receivers(&base.revision.code.interfaces, &mut changes, &cancel)
        .unwrap();
    assert_eq!(changes.facts.len(), 2);
    assert!(
        changes
            .facts
            .contains(&Dependency::Receivers(installed.views[&child]))
    );
    assert!(
        changes
            .facts
            .contains(&Dependency::Receivers(installed.views[&parent]))
    );
    assert!(
        !changes
            .facts
            .contains(&Dependency::Receivers(installed.views[&cold]))
    );
    assert_eq!(resolved.applications.len(), 3);
    assert_eq!(base.revision.code.interfaces.applications.len(), 2);
    for index in 0..2 {
        assert!(ptr::eq(
            &resolved.applications[index],
            &base.revision.code.interfaces.applications[index]
        ));
    }
    let added = &resolved.applications[2];
    assert_eq!(added.view, installed.views[&child]);
    assert_eq!(&*added.ancestors, &[1]);
    assert_eq!(
        resolved.select_view(2, installed.views[&child], installed.views[&parent]),
        Some(1)
    );
    let complete = link.finish();
    assert!(complete.views.ptr_eq(&installed.views));
    assert_eq!(complete.views[&cold], installed.views[&cold]);
    assert_eq!(complete.applications.size(), 3);
    assert_eq!(installed.applications.size(), 2);
}
