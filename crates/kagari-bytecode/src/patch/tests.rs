use super::*;
use crate::{
    artifact::CompactArtifact,
    program::{
        CompactVTable, DebugLocal, FuncDebugInfo, LocalKind, Origin, PcOrigin,
        contract::{
            BodyRole, Export, ExportTarget, Layout, Native, Shape, Static, Table, View, nominal,
        },
        sections::{Document, Reload},
    },
    verify::{Record, Site},
    wire::{self, chapter_14::standalone},
    word::{CompactOp, Opcode, Operands as Fields, ResultSlot, encode},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    jit::{CallSite, CallTarget, ConstructorKind, JitInstruction},
    layout::{StructFieldLayout, StructLayout},
    roots::Point,
    statics::StaticContract,
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use std::{assert_matches, ptr, slice};

pub(super) struct Script(pub(super) bool);

impl Authority for Script {
    fn writable(&self, _: &ModuleIdentity) -> bool {
        self.0
    }

    fn relationship(&self, _: &Patch, _: Row) -> bool {
        false
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

pub(super) fn installation(cancel: &CancellationToken) -> (Directory, CompactFunction) {
    let mut file = standalone();
    file.splice(0x58..=0x58, [1, 3, 2, 0, 0]);
    for (offset, value) in [(4, 154u32), (0x19, 64), (0x23, 50), (0x27, 0x8000_0032)] {
        file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let artifact = CompactArtifact::from_bytes(&file, cancel).unwrap();
    let body = artifact.program().program().functions[0].clone();
    (
        Directory::new(artifact.program(), cancel).unwrap().unwrap(),
        body,
    )
}

fn change(body: CompactFunction) -> Patch {
    Patch {
        modules: vec![Part::new(body.identity.module().clone())],
        functions: vec![Function::Replace(body)],
        ..Patch::default()
    }
}

#[test]
fn structural_layout_vector_changes_eligibility_and_publication_identity_only() {
    let cancel = CancellationToken::default();
    let (empty, body) = installation(&cancel);
    let mut file = standalone();
    file.splice(0x58..=0x58, [1, 3, 3, 0, 1, 2]);
    file.splice(0x3f..0x3f, [0x0f, 0]);
    file[0x3a] = 3;
    for (offset, value) in [(4, 157u32), (0x19, 67), (0x23, 53), (0x27, 0x8000_0035)] {
        file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let artifact = CompactArtifact::from_bytes(&file, &cancel).unwrap();
    let base = Directory::new(artifact.program(), &cancel)
        .unwrap()
        .unwrap();
    let array = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    let reload = artifact.program().program().reload.as_ref().unwrap();
    assert_eq!(reload.extra_layouts, slice::from_ref(&array));
    assert_ne!(base.predecessor(), empty.predecessor());
    // This raw vector already uses P2 order. Hash the prefix, expanded
    // manifest and expanded pool directly, independent of the writer.
    let canonical = [&file[0x1d..0x23], &file[0x2b..0x60], &file[0x88..]].concat();
    assert_eq!(
        base.predecessor(),
        blake3::derive_key("kagari compact publication base", &canonical)
    );

    file[0x5f] = 3;
    let bad = CompactArtifact::from_bytes(&file, &cancel).unwrap();
    assert_eq!(
        artifact.executable_fingerprint(&cancel).unwrap(),
        bad.executable_fingerprint(&cancel).unwrap()
    );
    assert!(Directory::new(bad.program(), &cancel).unwrap().is_none());

    let mut patch = change(body);
    patch.extra_layouts.push(array);
    let bytes = patch.encode(base.predecessor(), &cancel).unwrap();
    base.verify_bytes(&bytes, &Script(true), false, &cancel)
        .unwrap();
    let owner = DefinitionId::root(patch.modules[0].module.identity.clone()).unwrap();
    let missing = owner.child(DefinitionKind::Struct, "Absent", 0).unwrap();
    patch.extra_layouts[0] = Ty::array(Box::new(Ty::structure(nominal(&missing, &[]))));
    let bytes = patch.encode(base.predecessor(), &cancel).unwrap();
    assert_matches!(
        base.verify_bytes(&bytes, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Type,
            ..
        }))
    );
}

#[test]
fn new_application_preserves_an_unreferenced_installed_struct_category() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.reload = Some(Reload::default());
    let owner = program.modules[0].identity.clone();
    let declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Struct, "Wrap", 0)
        .unwrap();
    let wrap = |argument, is_value| Layout {
        access: Visibility::Public,
        shape: Shape::Structure(StructLayout {
            declaration: declaration.clone(),
            arguments: vec![Ty::builtin(argument)],
            is_value,
            fields: vec![],
        }),
    };
    let old = wrap(BuiltinType::I32, false);
    program.modules[0].layouts.push(old.clone());
    let initial = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let mut base = Directory::new(&initial, &cancel).unwrap().unwrap();
    let mut patch = Patch {
        modules: vec![Part::new(owner)],
        ..Patch::default()
    };
    let encode = |patch: &Patch| patch.encode(base.predecessor(), &cancel).unwrap();
    for argument in [BuiltinType::Bool, BuiltinType::I32] {
        patch.modules[0].module.layouts = vec![wrap(argument, true)];
        assert_matches!(
            base.verify_bytes(&encode(&patch), &Script(true), false, &cancel),
            Err(Error::Verify(VerifyError::InvalidProduct {
                rule: Rule::Update,
                reason: "installed struct category change",
                ..
            }))
        );
    }
    let new = wrap(BuiltinType::Bool, false);
    patch.modules[0].module.layouts = vec![new.clone()];
    let linked = base
        .verify_bytes(&encode(&patch), &Script(true), false, &cancel)
        .unwrap();
    base.commit(linked.extension, &cancel).unwrap();
    assert!(base.has_layout(&old.ty()) && base.has_layout(&new.ty()));
    assert!(!base.has_layout(&wrap(BuiltinType::Bool, true).ty()));
}

#[test]
fn patch_parent_borrows_the_installed_product_recipe_before_projection() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.reload = Some(Reload::default());
    let owner = program.modules[0].identity.clone();
    let root = DefinitionId::root(owner.clone()).unwrap();
    let wrapper = |name: &str, ty: Ty| {
        let declaration = root.child(DefinitionKind::Struct, name, 0).unwrap();
        let field = StructFieldLayout {
            declaration: declaration.child(DefinitionKind::Field, "item", 0).unwrap(),
            name: "item".into(),
            visibility: Visibility::Public,
            mutable: false,
            ty,
        };
        Layout {
            access: Visibility::Public,
            shape: Shape::Structure(StructLayout {
                declaration,
                arguments: vec![],
                is_value: true,
                fields: vec![field],
            }),
        }
    };
    let leaf = wrapper("Id", Ty::builtin(BuiltinType::U64));
    let parent = wrapper("Parent", leaf.ty());
    program.modules[0].layouts.push(leaf.clone());
    let initial = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let mut base = Directory::new(&initial, &cancel).unwrap().unwrap();
    let mut patch = Patch {
        modules: vec![Part::new(owner)],
        ..Patch::default()
    };
    patch.modules[0].module.layouts.push(parent.clone());
    let bytes = patch.encode(base.predecessor(), &cancel).unwrap();
    let next = base
        .verify_bytes(&bytes, &Script(true), false, &cancel)
        .unwrap();
    let original = initial.storage_layouts().product_for(&leaf.ty()).unwrap();
    let projected = next.bodies.verified.storage_layouts();
    assert!(ptr::eq(
        original,
        projected.product_for(&parent.ty()).unwrap()
    ));
    assert!(
        initial
            .storage_layouts()
            .product_for(&parent.ty())
            .is_none()
    );
    base.commit(next.extension, &cancel).unwrap();
    assert!(ptr::eq(
        original,
        base.storage.product_for(&parent.ty()).unwrap()
    ));
}

#[test]
fn a_pruned_provider_needs_selection_even_for_a_writable_importer() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.reload = Some(Reload::default());
    let client = program.modules[0].identity.clone();
    let library = ModuleIdentity::new("lib", ["math"]).unwrap();
    let initial = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let bare = Directory::new(&initial, &cancel).unwrap().unwrap();
    let installed =
        Directory::for_installation(&initial, Some(&HashSet::from([library.clone()])), &cancel)
            .unwrap()
            .unwrap();
    assert_eq!(bare.predecessor(), installed.predecessor());
    let mut provider = Part::new(library);
    provider.module.realization_of = Some(client.package().clone());
    let patch = Patch {
        modules: vec![Part::new(client), provider],
        ..Patch::default()
    };
    let bytes = patch.encode(bare.predecessor(), &cancel).unwrap();
    for (base, expected) in [
        (&bare, "unknown patch owner"),
        (&installed, "unselected fixed module"),
    ] {
        assert_matches!(
            base.verify_bytes(&bytes, &Script(true), false, &cancel),
            Err(Error::Verify(VerifyError::InvalidProduct {
                rule: Rule::Link, reason, ..
            })) if reason == expected
        );
    }
}

#[test]
fn installed_imports_must_be_unique_and_cannot_extend_the_input_module_indices() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.reload = Some(Reload::default());
    let mut supplier = Part::new(ModuleIdentity::single_file("supplier"));
    let owner = DefinitionId::root(supplier.module.identity.clone()).unwrap();
    let view = nominal(&owner.child(DefinitionKind::Trait, "View", 0).unwrap(), &[]);
    supplier.module.interfaces.push(View {
        interface: view.clone(),
        access: Visibility::Public,
        parents: vec![],
        methods: vec![],
    });
    let export = Export {
        name: "supplier".into(),
        target: ExportTarget::Module(ModuleRef::new(1)),
    };
    supplier.module.exports.push(export.clone());
    program.modules.push(supplier.module.clone());
    let module = &mut program.modules[0];
    module.dependencies.push(ModuleRef::new(1));
    let owner = DefinitionId::root(module.identity.clone()).unwrap();
    let mut import = Native {
        instance: program.functions[0].identity.clone(),
        access: Visibility::Private,
        signature: program.functions[0].signature.clone(),
        receiver_access: None,
        callbacks: vec![],
        result_adapter: None,
    };
    import.instance.declaration = owner.child(DefinitionKind::Function, "one", 0).unwrap();
    import.signature.result = Ty::interface(view);
    module.native_imports.push(import.clone());
    let mut part = Part::new(module.identity.clone());
    part.import_refs.push(import.instance.clone());
    import.instance.declaration = owner.child(DefinitionKind::Function, "two", 0).unwrap();
    module.native_imports.push(import.clone());
    import.access = Visibility::Public;
    module.native_imports.push(import.clone());
    let initial = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let directory = Directory::new(&initial, &cancel).unwrap().unwrap();
    let mut patch = Patch {
        modules: vec![part],
        ..Patch::default()
    };
    // The installed signature pulls in the supplier. Its implicit M1
    // cannot be named by an incoming export without an explicit owner.
    let linked = directory
        .verify(patch.clone(), &Script(true), false, &cancel)
        .unwrap();
    assert_eq!(
        linked.bodies.program().modules[1].identity,
        supplier.module.identity
    );
    patch.modules[0].module.exports.push(export);
    assert_matches!(
        directory.verify(patch.clone(), &Script(true), false, &cancel),
        Err(Error::Codec(CompactCodecError::Invalid("module index")))
    );
    patch.modules.push(Part::new(supplier.module.identity));
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    let linked = directory
        .verify_bytes(&bytes, &Script(true), false, &cancel)
        .unwrap();
    assert_eq!(linked.bodies.program().modules[0].exports.len(), 1);
    patch.modules[0].import_refs[0] = import.instance;
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    assert_matches!(
        directory.verify_bytes(&bytes, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "ambiguous importer binding",
            ..
        }))
    );
}

#[test]
fn noncallable_keys_cannot_encode_as_an_ordinary_function_with_a_literal_name() {
    let cancel = CancellationToken::default();
    let (directory, mut main) = installation(&cancel);
    let owner = DefinitionId::root(main.identity.module().clone()).unwrap();
    let mut patch = change(main.clone());
    main.identity.declaration = owner
        .child(DefinitionKind::Function, "@3:0:3:bad", 0)
        .unwrap();
    patch.functions = vec![Function::Add(main.clone())];
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    let linked = directory
        .verify_bytes(&bytes, &Script(true), false, &cancel)
        .unwrap();
    assert_eq!(linked.bodies.program().functions[0].identity, main.identity);
    main.identity.declaration = owner.child(DefinitionKind::Struct, "bad", 0).unwrap();
    patch.functions = vec![Function::Add(main.clone())];
    assert_matches!(
        directory.verify(patch, &Script(true), false, &cancel),
        Err(Error::Codec(CompactCodecError::Invalid("symbol kind")))
    );
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.functions[0] = main;
    assert_matches!(
        VerifiedCompactProgram::new(program, &cancel),
        Err(VerifyError::InvalidProduct {
            rule: Rule::Type,
            reason: "duplicate or invalid concrete body key",
            ..
        })
    );
}

struct Selected(Table);

impl Authority for Selected {
    fn writable(&self, _: &ModuleIdentity) -> bool {
        true
    }

    fn relationship(&self, patch: &Patch, row: Row) -> bool {
        row == Row::new(ModuleRef::new(0), 0)
            && patch.modules[0].module.vtables[0].definition() == Some(&self.0)
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

#[test]
fn approved_first_view_checks_its_substitution_without_granting_a_module_edge() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.reload = Some(Reload::default());
    let mut api = Part::new(ModuleIdentity::single_file("api"));
    let mut script = Part::new(program.modules[0].identity.clone());
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(api.module.clone());
    let initial = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let directory = Directory::new(&initial, &cancel).unwrap().unwrap();

    let cell = Layout {
        access: Visibility::Public,
        shape: Shape::Structure(StructLayout {
            is_value: false,
            declaration: DefinitionId::root(script.module.identity.clone())
                .unwrap()
                .child(DefinitionKind::Struct, "Cell", 0)
                .unwrap(),
            arguments: vec![],
            fields: vec![],
        }),
    };
    let read = DefinitionId::root(api.module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "Read", 0)
        .unwrap();
    let view = View {
        interface: nominal(&read, &[cell.ty()]),
        access: Visibility::Public,
        parents: vec![],
        methods: vec![],
    };
    let table = Table {
        view: view.interface.clone(),
        access: Visibility::Public,
        receiver: cell.ty(),
        targets: vec![],
        parents: vec![],
    };
    script
        .module
        .vtables
        .push(CompactVTable::Definition(table.clone()));
    script.module.layouts.push(cell.clone());
    api.module.interfaces.push(view.clone());
    let mut patch = Patch {
        modules: vec![script, api],
        ..Patch::default()
    };
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    assert_matches!(
        directory.verify_bytes(&bytes, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Update,
            reason: "installed view or new interface",
            ..
        }))
    );
    let approved = Selected(table);
    let linked = directory
        .verify(patch.clone(), &approved, false, &cancel)
        .unwrap();
    assert_eq!(
        linked.bodies.program().modules[1].interfaces,
        slice::from_ref(&view)
    );

    let mut other = view;
    other.interface.arguments[0] = Ty::builtin(BuiltinType::I32);
    patch.modules[1].module.interfaces.push(other);
    assert_matches!(
        directory.verify(patch.clone(), &approved, false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Update,
            reason: "installed view or new interface",
            ..
        }))
    );
    patch.modules[1].module.interfaces.pop();
    // Neither an ordinary type operand nor a new Native import can use
    // the substitution as authorization for an otherwise absent edge.
    let body = &initial.program().functions[0];
    let mut instance = body.identity.clone();
    instance.declaration = DefinitionId::root(instance.module().clone())
        .unwrap()
        .child(DefinitionKind::Function, "external", 0)
        .unwrap();
    patch.modules[1].module.native_imports.push(Native {
        instance,
        access: Visibility::Public,
        signature: body.signature.clone(),
        receiver_access: None,
        callbacks: vec![],
        result_adapter: None,
    });
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    assert_matches!(
        directory.verify_bytes(&bytes, &approved, false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "Native binding owner or access",
            ..
        }))
    );
    patch.modules[1].module.native_imports.clear();
    patch.modules[1].module.structures.push(cell.ty());
    assert_matches!(
        directory.verify(patch, &approved, false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Type,
            reason: "undeclared type dependency",
            ..
        }))
    );
}

#[test]
fn installed_ancestor_rows_are_not_make_interface_operands() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.reload = Some(Reload::default());
    let mut body = program.functions[0].clone();
    let module = &mut program.modules[0];
    let owner = DefinitionId::root(module.identity.clone()).unwrap();
    let mut parents = Vec::new();
    let mut rows = Vec::new();
    let receiver = body.signature.result.clone();
    for name in ["Parent", "Child"] {
        let view = nominal(&owner.child(DefinitionKind::Trait, name, 0).unwrap(), &[]);
        module.interfaces.push(View {
            interface: view.clone(),
            access: Visibility::Public,
            parents,
            methods: vec![],
        });
        module.vtables.push(CompactVTable::Definition(Table {
            view: view.clone(),
            access: Visibility::Public,
            receiver: receiver.clone(),
            targets: vec![],
            parents: rows,
        }));
        parents = vec![view];
        rows = vec![Row::new(ModuleRef::new(0), 0)];
    }
    let child = Ty::interface(parents.pop().unwrap());
    let initial = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let directory = Directory::new(&initial, &cancel).unwrap().unwrap();
    let mut patch = change(body.clone());
    let name = owner.child(DefinitionKind::Trait, "Child", 0).unwrap();
    assert!(directory.types(&name).eq([child.clone()]));
    patch.modules[0].row_refs.push((receiver, child.clone()));
    let entry = body.identity.clone();
    body.identity.declaration = owner.child(DefinitionKind::Function, "make", 0).unwrap();
    body.refs.push(SlotType::Value(child));
    let mut build = |table| {
        let mut edited = body.clone();
        let make = encode(
            Opcode::MakeInterface,
            Fields::MakeInterface {
                dst: 0,
                receiver: 0,
                bank: SlotBank::Scalar,
                table,
            },
        )
        .unwrap();
        edited.words.splice(1..1, make.as_words().iter().copied());
        patch.functions = vec![Function::Reference(entry.clone()), Function::Add(edited)];
        let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
        directory.verify_bytes(&bytes, &Script(true), false, &cancel)
    };
    assert_matches!(
        build(1),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Link,
            site: Site {
                record: Record::Function(1),
                pc: Some(1)
            },
            ..
        }))
    );
    let linked = build(0).unwrap();
    assert_eq!(linked.bodies.program().modules[0].vtables.len(), 2);
}

#[test]
fn only_admitted_evidence_enables_changes_and_competing_drafts_cannot_both_commit() {
    let cancel = CancellationToken::default();
    let mut file = standalone();
    let assert_execution_only = |file: &[u8]| {
        let artifact = CompactArtifact::from_bytes(file, &cancel).unwrap();
        assert_eq!(
            artifact.program().program().functions[0].words[0]
                .0
                .to_le_bytes(),
            [1, 0, 42, 0]
        );
        assert!(
            Directory::new(artifact.program(), &cancel)
                .unwrap()
                .is_none()
        );
    };
    assert_execution_only(&file);
    file.splice(0x58..=0x58, [1, 3, 2, 0, 1]);
    for (offset, value) in [(4, 154u32), (0x19, 64), (0x23, 50), (0x27, 0x8000_0032)] {
        file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    assert_execution_only(&file);
    let (mut directory, mut body) = installation(&cancel);
    let old = directory.predecessor();
    let mut prepare = |value| {
        body.words[0] = CompactOp(u32::from_le_bytes([1, 0, value, 0]));
        change(body.clone()).encode(old, &cancel).unwrap()
    };
    let left = prepare(43);
    let right = prepare(44);
    let sealed = directory
        .clone()
        .with_scope(ReloadScope(Some(Arc::from([]))));
    assert_matches!(
        sealed.verify_bytes(&left, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "unauthorized function owner",
            ..
        }))
    );
    assert_matches!(
        directory.verify_bytes(&left, &Script(false), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "unauthorized function owner",
            ..
        }))
    );
    let left = directory
        .verify_bytes(&left, &Script(true), false, &cancel)
        .unwrap();
    let right = directory
        .verify_bytes(&right, &Script(true), false, &cancel)
        .unwrap();
    let (parts, vm) = left
        .bodies
        .prepare_for_link(None, None, &HashSet::new(), &cancel)
        .unwrap();
    assert!(vm.projected.is_empty());
    assert_eq!(parts.decoded.len(), 1);
    assert_eq!(parts.program.functions[0].access, body.access);
    assert_eq!(left.slots, [Some(FunctionRef::new(0))]);
    directory.commit(left.extension, &cancel).unwrap();
    assert_matches!(
        directory.commit(right.extension, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Update,
            ..
        }))
    );
    assert_eq!(
        blake3::Hash::from_bytes(directory.predecessor())
            .to_hex()
            .as_str(),
        "f521b35c2197d36980d8efa113ba65058ca6f946d6097c9a59457a11706402ef"
    );
}

#[test]
fn extending_a_local_grant_preserves_the_owner_and_isolates_other_branches() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    let row = Row::new(ModuleRef::new(0), 0);
    program.reload = Some(Reload {
        recipes: vec![Recipe {
            cell: row,
            direct: vec![42],
            bindings: vec![],
        }],
        extra_layouts: vec![],
    });
    let module = &mut program.modules[0];
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let mut init = program.functions[0].clone();
    init.role = BodyRole::Initializer;
    init.access = Visibility::Private;
    init.identity.declaration = root.child(DefinitionKind::Function, "init", 0).unwrap();
    let cell = Static {
        contract: StaticContract {
            declaration: root.child(DefinitionKind::Static, "state", 0).unwrap(),
            supplier: module.identity.clone(),
            name: "state".into(),
            ty: init.signature.result.clone(),
            mutable: true,
            visibility: Visibility::Private,
        },
        arguments: vec![],
        initializer: FunctionRef::new(1),
        permitted: Some(vec![FunctionRef::new(0), FunctionRef::new(1)]),
    };
    let key = directory::cell_key(&cell).unwrap();
    module.statics.push(cell);
    program.functions[0].identity.arguments = vec![init.signature.result.clone()];
    program.functions.push(init);
    let mut original = program.functions[0].clone();
    let initial = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let mut granted = Directory::new(&initial, &cancel).unwrap().unwrap();
    let mut sibling = granted.clone();
    let mut fresh = original.clone();
    fresh.identity.arguments = vec![Ty::builtin(BuiltinType::Bool)];
    let mut part = Part::new(key.owner.clone());
    part.cell_refs.push(key);
    let mut patch = Patch {
        modules: vec![part],
        functions: vec![Function::Add(fresh.clone())],
        ..Patch::default()
    };
    patch.grants.push(Grant {
        cell: row,
        permitted: vec![FunctionRef::new(0)],
    });
    for directory in [&mut granted, &mut sibling] {
        let draft = directory
            .verify(patch.clone(), &Script(true), false, &cancel)
            .unwrap();
        directory.commit(draft.extension, &cancel).unwrap();
        patch.grants.clear();
    }

    let instances = granted
        .applications(&fresh.identity.declaration)
        .collect::<Vec<_>>();
    assert_eq!(instances.len(), 2);
    for id in [&original.identity, &fresh.identity] {
        assert!(instances.contains(&id));
        assert_eq!(granted.signature(id), Some(&original.signature));
    }
    assert_ne!(
        granted.slot(&fresh.identity),
        granted.slot(&original.identity)
    );

    // Both branches now have the same functions. Only one extended the grant.
    let load = encode(Opcode::LoadStaticScalar, Fields::Index { reg: 0, index: 0 }).unwrap();
    for body in [&mut original, &mut fresh] {
        body.words.splice(..1, load.as_words().iter().copied());
    }
    patch.functions = vec![Function::Replace(original), Function::Replace(fresh)];
    granted
        .verify(patch.clone(), &Script(true), false, &cancel)
        .unwrap();
    assert_matches!(
        sibling.verify(patch, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "function-local static access",
            site: Site {
                record: Record::Function(1),
                pc: Some(0)
            },
        }))
    );
}

#[test]
fn patch_checks_capture_prefixes_and_keeps_selected_carriers_distinct() {
    let cancel = CancellationToken::default();
    let (mut directory, mut body) = installation(&cancel);
    body.identity.declaration = DefinitionId::root(body.identity.module().clone())
        .unwrap()
        .child(DefinitionKind::Function, "closure", 0)
        .unwrap();
    body.access = Visibility::Private;
    body.role = BodyRole::Captured;
    let text = Ty::builtin(BuiltinType::String);
    // The Cell after the prefix is not captured by the first version.
    body.refs = vec![SlotType::Value(text.clone()), SlotType::Cell(text.clone())];
    body.words.splice(
        ..0,
        encode(Opcode::CaptureRef, Fields::A { a: 0 })
            .unwrap()
            .as_words()
            .iter()
            .copied(),
    );
    let admit = |base: &mut Directory, body: CompactFunction| -> Result<_, Error> {
        let patch = Patch {
            modules: vec![Part::new(body.identity.module().clone())],
            functions: vec![Function::Add(body)],
            ..Patch::default()
        };
        let bytes = patch.encode(base.predecessor(), &cancel).unwrap();
        let patch = base.verify_bytes(&bytes, &Script(true), false, &cancel)?;
        base.commit(patch.extension, &cancel)?;
        Ok(patch.bodies.verified)
    };
    let id = FunctionRef::new(0);
    let old = admit(&mut directory, body.clone()).unwrap();
    let old_entry = old.closure_entry(id).unwrap();
    assert_eq!(old_entry.capture_counts(), (1, 0));
    assert_eq!(old_entry.entry_pc(), 1);

    let mut skipped = body.clone();
    skipped.words[0] = encode(Opcode::CaptureRef, Fields::A { a: 1 })
        .unwrap()
        .as_words()[0];
    assert_matches!(
        admit(&mut directory, skipped),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Root,
            reason: "closure capture must extend the incoming bank prefix",
            site: Site {
                record: Record::Function(0),
                pc: Some(0)
            },
        }))
    );

    body.refs[0] = SlotType::Cell(text.clone());
    let new = admit(&mut directory, body).unwrap();
    assert_eq!(
        new.closure_entry(id).unwrap().captures(),
        &[SlotType::Cell(text.clone())]
    );
    assert_eq!(old_entry.captures(), &[SlotType::Value(text)]);
}

#[test]
fn references_resolve_without_body_rows_and_errors_use_input_ordinals() {
    let cancel = CancellationToken::default();
    let (mut directory, mut main) = installation(&cancel);
    let mut leaf = main.clone();
    leaf.identity.declaration = DefinitionId::root(main.identity.module().clone())
        .unwrap()
        .child(DefinitionKind::Function, "leaf", 0)
        .unwrap();
    leaf.access = Visibility::Private;
    let mut patch = change(main.clone());
    patch.functions = vec![Function::Add(leaf.clone())];
    let pinned = directory.clone();
    let rejected = pinned
        .verify(patch.clone(), &Script(true), false, &cancel)
        .unwrap();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_matches!(
        directory.commit(rejected.extension, &cancelled),
        Err(Error::Verify(VerifyError::Cancelled))
    );
    assert_eq!(directory.predecessor(), pinned.predecessor());
    let added = directory
        .verify(patch.clone(), &Script(true), false, &cancel)
        .unwrap();
    let leaf_slot = FunctionRef::new(1);
    assert_eq!(added.slots, [Some(leaf_slot)]);
    assert!(directory.slot(&leaf.identity).is_none());
    directory.commit(added.extension, &cancel).unwrap();
    assert_eq!(directory.slot(&leaf.identity), Some(leaf_slot));
    assert!(pinned.slot(&leaf.identity).is_none());
    assert_matches!(
        directory.verify(patch, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Update,
            reason: "installed function collision",
            ..
        }))
    );
    main.words.clear();
    main.refs.push(SlotType::Value(Ty::new(TyKind::Function {
        params: leaf.signature.params.clone(),
        result: Box::new(leaf.signature.result.clone()),
    })));
    let mut emit = |op, fields| {
        main.words
            .extend_from_slice(encode(op, fields).unwrap().as_words())
    };
    // The named value is live across the direct call to the same installed
    // reference. Neither operation can use a patch-local callee placement.
    emit(
        Opcode::MakeClosure,
        Fields::MakeClosure {
            ref_base: 0,
            scalar_base: 0,
            dst: 0,
            target: 0,
        },
    );
    emit(
        Opcode::CallDirect,
        Fields::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            target: 0,
            result: ResultSlot::Scalar(0),
        },
    );
    emit(
        Opcode::CallClosure,
        Fields::CallClosure {
            receiver: 0,
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Scalar(0),
        },
    );
    emit(Opcode::ReturnScalar, Fields::A { a: 0 });
    main.debug = FuncDebugInfo::default();
    // The watch names a real local before its first write. Rejection of
    // the watch must preserve origins and the required V-WORD check below.
    main.debug.origins.push(PcOrigin {
        pc: 2,
        origin: Origin::Source {
            file: 0,
            span: 1..4,
        },
    });
    main.debug.locals.push(DebugLocal {
        name: "result".into(),
        bank: SlotBank::Scalar,
        slot: 0,
        pcs: 0..7,
        kind: LocalKind::Local,
        mutable: true,
        depth: 1,
    });
    let mut patch = change(main);
    patch.source_manifest = Some(Diagnostics {
        documents: vec![Document {
            uri: "p.kgr".into(),
            byte_length: 4,
            fingerprint: [0; 32],
        }],
    });
    patch
        .functions
        .insert(0, Function::Reference(leaf.identity.clone()));
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    let linked = directory
        .verify_bytes(&bytes, &Script(true), false, &cancel)
        .unwrap();
    assert_eq!(linked.slots, [Some(FunctionRef::new(0)), Some(leaf_slot)]);
    let (parts, jit) = linked
        .bodies
        .prepare_for_link(
            Some(ProjectionRequest::default()),
            None,
            &HashSet::new(),
            &cancel,
        )
        .unwrap();
    assert_eq!(parts.program.functions.len(), 1);
    let debug = &parts.program.functions[0].debug;
    assert!(debug.locals.is_empty());
    assert_eq!(
        debug.origins,
        [PcOrigin {
            pc: 2,
            origin: Origin::Source {
                file: 0,
                span: 1..4
            }
        }]
    );
    assert_matches!(
        parts.decoded[0][1].operands,
        Fields::CallDirect { target: 1, .. }
    );
    let [Some(body)] = jit.projected.as_slice() else {
        panic!("expected only the projected caller");
    };
    let ops = &body.blocks[0].instructions;
    assert_matches!(&ops[0], JitInstruction::Construct(site) if matches!(site.kind, ConstructorKind::Named));
    assert_matches!(
        ops[1],
        JitInstruction::Call(CallSite {
            target: CallTarget::Current(1),
            ..
        })
    );
    assert_matches!(
        ops[2],
        JitInstruction::Call(CallSite {
            target: CallTarget::Closure(_),
            ..
        })
    );
    let roots = jit.local_roots[0].as_ref().unwrap();
    assert!(roots.masks(Point::suspended(2)).eq([1]));
    assert!(roots.masks(Point::after(4)).eq([0]));
    let Function::Replace(caller) = &mut patch.functions[1] else {
        unreachable!()
    };
    caller.words[6] = encode(Opcode::ReturnScalar, Fields::A { a: 1 })
        .unwrap()
        .as_words()[0];
    assert_matches!(
        directory.verify(patch, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Word,
            site: Site {
                record: Record::Function(1),
                pc: Some(6)
            },
            ..
        }))
    );
    directory.commit(linked.extension, &cancel).unwrap();
    assert_eq!(directory.slot(&leaf.identity), Some(leaf_slot));
}
