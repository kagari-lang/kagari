use std::{iter, ptr, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{
        CompactProgram, ModuleRef,
        contract::{BodyRole, HostField, Key, Layout, ServiceRole, Shape, nominal},
    },
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_program,
    },
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    code::{Bindings, BodyIndex, LinkError, StagedProgram},
    host::{HostBindings, HostFault, HostFieldBinding, HostStore},
};

use super::{add_body, emit, empty_product, patch, source_free_product, verify};

const ASYNC: &str = include_str!("../../../../kagari-compiler/tests/fixtures/compact-async.kgr");

#[test]
fn future_operands_select_exact_resumes_with_verified_watch_metadata() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new("compact-async.kgr", ASYNC));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), &cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || (module.package().as_str() == "kagari-core" && module.path_eq(&["future"])))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            &cancel,
        )
        .unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    let verified = verify(compact_emit::emit(&mir, &cancel).unwrap());
    let factory = verified
        .program()
        .functions
        .iter()
        .find(|body| {
            body.identity.declaration.name() == Some("chain") && body.role == BodyRole::Ordinary
        })
        .unwrap()
        .identity
        .clone();
    let staged = StagedProgram::link(verified, &cancel).unwrap();
    let slot = staged.function_ref(&factory).unwrap();
    assert!(staged.bind_named(&factory).is_some());
    let factory_body = staged.image.function(slot).unwrap();
    assert!(!factory_body.is_async);
    let make = factory_body
        .packed_instructions()
        .find(|instruction| instruction.opcode() == Opcode::MakeFuture)
        .unwrap();
    let target = BodyIndex::new(make.script_target());
    let owner = staged
        .image
        .code
        .child(staged.image.body_index(slot).unwrap(), target);
    let resume = owner.body(target).unwrap();
    assert!(resume.is_async);
    assert_ne!(*resume.symbols.version.function, factory);
    assert!(
        staged
            .bind_named(&resume.symbols.version.function)
            .is_none()
    );
    assert_eq!((resume.ref_param_count, resume.scalar_param_count), (2, 2));

    let pc = resume
        .packed_instructions()
        .scan(resume.word_pc(resume.entry_pc) as u32, |pc, op| {
            let start = *pc;
            *pc = op.next_pc(*pc as usize) as u32;
            Some((start, op.opcode()))
        })
        .find_map(|(pc, opcode)| (opcode == Opcode::Await).then_some(pc))
        .unwrap();
    // Include synchronous calls and the first ordinal beyond the body.
    let sites: Vec<_> = iter::successors(Some(resume.entry_pc), |pc| Some(pc.next()))
        .take(resume.packed_instructions().count() + 1)
        .filter_map(|site| resume.park(site).map(|mask| (site, mask.pc)))
        .collect();
    let awaiting = resume.exec_pc(pc as usize);
    assert_eq!(sites, [(awaiting, pc)]);
    assert_eq!(resume.word_pc(awaiting), pc as usize);
    let park = resume.park(awaiting).unwrap();
    let watched = |name| {
        let local = resume
            .debug_locals()
            .iter()
            .find(|local| local.name == name && local.pcs.contains(&pc))
            .unwrap();
        assert_eq!(local.bank, SlotBank::Ref);
        usize::from(local.slot)
    };
    let has = |mask: &[u64], slot: usize| (mask[slot / 64] >> (slot % 64)) & 1 == 1;
    assert!(has(park.watch_mask(), watched("watched")));
    assert!(!has(park.ref_mask(), watched("watched")));
    assert!(has(park.ref_mask(), watched("count")));
}

#[test]
fn host_fields_are_relocated_and_keep_one_installation_on_reload() {
    let cancel = CancellationToken::default();
    let (draft, schema, field) = host_product();
    let draft = source_free_product(draft, &cancel).into_parts().program;
    let load = || VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
    let unused = HostFieldRef::new(
        field
            .owner()
            .child(DefinitionKind::Field, "unused", 0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        StagedProgram::link(load(), &cancel).unwrap_err(),
        LinkError::HostField {
            field: unused.field().clone(),
            source: HostFault::MissingSchema,
        }
    );

    let mut wrong = HostBindings::default();
    let mut mismatch = schema.clone();
    mismatch.definition.fields[0].ty = Ty::builtin(BuiltinType::Bool);
    wrong.install_type::<i32>(mismatch).unwrap();
    assert_eq!(
        StagedProgram::link_with_bindings(load(), Bindings::host(Arc::new(wrong)), &cancel)
            .unwrap_err(),
        LinkError::HostField {
            field: unused.field().clone(),
            source: HostFault::FieldBindingMismatch,
        }
    );

    let mut bindings = HostBindings::default();
    let installed = bindings.install_type::<i32>(schema).unwrap();
    bindings
        .bind_field(
            &field,
            HostFieldBinding::new(|value: &i32| Ok(*value))
                .with_setter(|_, next| Ok(move |target: &mut i32| *target = next)),
        )
        .unwrap();
    let mut bindings = Arc::new(bindings);
    assert_eq!(
        StagedProgram::link_with_bindings(load(), Bindings::host(bindings.clone()), &cancel)
            .unwrap_err(),
        LinkError::HostField {
            field: unused.field().clone(),
            source: HostFault::MissingFieldBinding,
        }
    );
    Arc::get_mut(&mut bindings)
        .unwrap()
        .bind_field(
            &unused,
            HostFieldBinding::<i32, i32>::new(|_| {
                panic!("linking must not call the unused getter")
            }),
        )
        .unwrap();
    // T1 admits a second, distinct Host key offline. L3 must not bind it
    // through the already installed zero-argument Counter schema.
    let mut applied = draft.clone();
    let mut extra = applied.modules[1].layouts[0].clone();
    let Shape::Service { ty, .. } = &mut extra.shape else {
        panic!("expected Counter service");
    };
    *ty = Ty::new(TyKind::Host(nominal(
        field.owner(),
        &[Ty::builtin(BuiltinType::I32)],
    )));
    applied.modules[1].layouts.push(extra);
    let applied = source_free_product(applied, &cancel);
    assert_eq!(
        StagedProgram::link_with_bindings(applied, Bindings::host(bindings.clone()), &cancel)
            .unwrap_err(),
        LinkError::HostSchema {
            declaration: field.owner().clone(),
            source: HostFault::SchemaMismatch,
        }
    );
    let first =
        StagedProgram::link_with_bindings(load(), Bindings::host(bindings.clone()), &cancel)
            .unwrap();
    let mut store = HostStore::new(first.image.host_bindings().unwrap());
    let handle = store.insert_host(&installed, 7_i32).unwrap();
    let mut change = patch::bodies(&first, draft.clone());
    change.modules[0].module.host_fields = draft.modules[0].host_fields.clone();
    let successor = patch::prepare(&first, &change, &cancel).unwrap();
    let identity = &draft.functions[0].identity;
    let slot = first.function_ref(identity).unwrap();
    assert_eq!(successor.function_ref(identity), Some(slot));
    let before = first.image.function(slot).unwrap();
    let after = successor.image.function(slot).unwrap();
    assert!(ptr::eq(
        successor.image.host_bindings().unwrap(),
        bindings.as_ref()
    ));
    for body in [before, after] {
        let get = body.instruction(0);
        let set = body.instruction(get.next_pc(0));
        assert_eq!(
            (get.opcode(), set.opcode()),
            (Opcode::HostGetFieldScalar, Opcode::HostSetFieldScalar)
        );
        assert_eq!((get.index(), set.index()), (0, 0));
    }
    let field = after.host_field(0);
    assert!(ptr::eq(before.host_field(0), field));
    let mut access = store.access();
    assert_eq!(access.get_scalar(handle, field).unwrap(), 7);
    access.set_scalar(handle, field, 13, &cancel).unwrap();
    assert_eq!(access.get_scalar(handle, field).unwrap(), 13);
}

fn host_product() -> (CompactProgram, TypeDeclaration, HostFieldRef) {
    let mut program = empty_product("prepared-host");
    program.modules.extend(empty_product("host-source").modules);
    let owner = DefinitionId::root(program.modules[1].identity.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Counter", 0)
        .unwrap();
    let member =
        |name| HostFieldRef::new(owner.child(DefinitionKind::Field, name, 0).unwrap()).unwrap();
    let field = member("value");
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let definition = TypeDef {
        name: "Counter".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
        }),
        generic_params: Vec::new(),
        bounds: Vec::new(),
        variants: Vec::new(),
        fields: [("unused", false), ("value", true)]
            .map(|(name, mutable)| FieldDef {
                name: name.into(),
                ty: i32_ty.clone(),
                mutable,
                visibility: Visibility::Public,
                host_policy: Some(HostFieldPolicy { readable: true }),
            })
            .into(),
    };
    let schema = TypeDeclaration {
        declaration: owner.clone(),
        definition: definition.clone(),
    };
    let host = Ty::host(owner.clone());
    program.modules[1].layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Service {
            ty: host.clone(),
            role: ServiceRole::Host,
            binding: Key {
                owner: owner.module().clone(),
                symbol: "Counter".into(),
                arguments: vec![],
            },
        },
    });
    let index = add_body(&mut program, "update", i32_ty.clone());
    let client = &mut program.modules[0];
    client.dependencies.push(ModuleRef::new(1));
    client.host_fields = definition
        .fields
        .iter()
        .map(|f| HostField {
            owner: host.clone(),
            binding: f.name.as_str().into(),
            ty: f.ty.clone(),
            read: true,
            write: f.mutable,
        })
        .collect();
    let body = &mut program.functions[index];
    body.signature.params.push(host.clone());
    body.refs.push(SlotType::Value(host));
    body.scalars.push(SlotType::Value(i32_ty));
    for opcode in [Opcode::HostGetFieldScalar, Opcode::HostSetFieldScalar] {
        emit(
            body,
            opcode,
            Operands::Field {
                receiver: 0,
                value: 0,
                field: 1,
            },
        );
    }
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    (program, schema, field)
}
