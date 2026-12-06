use super::*;
use crate::test_support::{bytecode::load_bytecode, native::program::ProgramFixture};
use crate::{
    error::RuntimeErrorKind,
    execution::roots::ExecutionRoots,
    execution_metadata::managed::sources::MetadataSource,
    frame::types::{EnvironmentRecord, TypeEnvironment, operations::OperationBindings},
    module::{EnumVariantRef, StructLayoutRef},
    native::{callable::StoredCallable, storage_type::StorageType},
    test_support::layouts as layout_fixtures,
    value::{aggregates::tuples::TupleObject, carriers::ScopedValue},
    value_check,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{module::BytecodeModule, program::ModuleRef};
use kagari_exec::{
    call_contracts::generic::GenericBody,
    declarations::{TypeDef, TypeDefKind},
    exec_types::PublicItem,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};
use std::thread;

fn binder(owner: DefinitionId) -> GenericParam {
    GenericParam {
        owner: owner.into(),
        position: 0,
    }
}

fn binder_fixture(runtime: &mut Runtime) -> (ExecutableModule, [GenericParam; 2]) {
    let identity = ModuleIdentity::single_file("binders.kgr");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let parameters = ["Parent", "Child"]
        .map(|name| binder(root.child(DefinitionKind::Struct, name, 0).unwrap()));
    let public_items = parameters
        .iter()
        .map(|parameter| {
            PublicItem::Type(TypeDef {
                name: parameter.owner.authored().unwrap().name().unwrap().into(),
                kind: TypeDefKind::Struct,
                generic_params: vec![parameter.clone()],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            })
        })
        .collect();
    let code = ProgramFixture {
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity,
            public_items,
            ..Default::default()
        }],
    }
    .build();
    let installed = load_bytecode(runtime, "binders", code).unwrap();
    (runtime.select_program(&installed).unwrap(), parameters)
}

fn argument(runtime: &Runtime, owner: &ExecutableModule, kind: BuiltinType) -> TypeArgument {
    runtime
        .resolve_type_arguments(owner, &[Ty::builtin(kind)])
        .unwrap()
        .remove(0)
}

#[test]
fn scoped_frame_binders_preserve_parent_scope_after_runtime_drop() {
    let mut runtime = Runtime::default();
    let (owner, [parent_parameter, child_parameter]) = binder_fixture(&mut runtime);
    let parent = Arc::new(
        TypeBindings::new(
            &owner,
            vec![parent_parameter.clone()],
            vec![argument(&runtime, &owner, BuiltinType::I32)],
        )
        .unwrap(),
    );
    let mut child = TypeBindings::new(
        &owner,
        vec![child_parameter.clone()],
        vec![argument(&runtime, &owner, BuiltinType::String)],
    )
    .unwrap();
    child.include(Some(parent.clone())).unwrap();
    let body = GenericBody {
        parameters: vec![child_parameter, parent_parameter],
        bounds: vec![],
    };
    assert!(child.matches(&body));
    let mut reversed = body.clone();
    reversed.parameters.reverse();
    assert!(!child.matches(&reversed));
    let expression = Ty::tuple(body.parameters.iter().map(GenericParam::as_type).collect());
    let expected = Ty::tuple(vec![
        Ty::builtin(BuiltinType::String),
        Ty::builtin(BuiltinType::I32),
    ]);
    assert_eq!(child.resolve(&expression).unwrap(), expected);
    let retained = child.clone();
    drop((child, parent, owner, runtime));
    assert_eq!(retained.resolve(&expression).unwrap(), expected);
    let unbound = DefinitionId::root(ModuleIdentity::single_file("foreign.kgr")).unwrap();
    assert!(retained.argument(&unbound.into(), 0).is_none());
}

#[test]
fn environments_reject_duplicate_binders_and_foreign_publication_parents() {
    let mut runtime = Runtime::default();
    let (owner, [parameter, _]) = binder_fixture(&mut runtime);
    let parent = Arc::new(
        TypeBindings::new(
            &owner,
            vec![parameter.clone()],
            vec![argument(&runtime, &owner, BuiltinType::I32)],
        )
        .unwrap(),
    );
    let mut duplicate = TypeBindings::new(
        &owner,
        vec![parameter],
        vec![argument(&runtime, &owner, BuiltinType::String)],
    )
    .unwrap();
    assert!(duplicate.include(Some(parent.clone())).is_err());
    let (foreign, [_, other_parameter]) = binder_fixture(&mut runtime);
    let mut child = TypeBindings::new(
        &foreign,
        vec![other_parameter],
        vec![argument(&runtime, &foreign, BuiltinType::String)],
    )
    .unwrap();
    assert!(child.include(Some(parent)).is_err());

    let tuple = GenericParam {
        owner: BinderOwner::Tuple(Box::new(TupleBinder {
            module: owner.bytecode.identity.clone(),
            protocol: TupleProtocol::PartialEq,
            arity: 1,
            role: TupleBinderRole::Helper,
        })),
        position: 0,
    };
    assert!(tuple.as_type().within_wire_limits());
    let error = TypeBindings::new(
        &owner,
        vec![tuple],
        vec![argument(&runtime, &owner, BuiltinType::I32)],
    )
    .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(error.to_string().contains("unadmitted generic binder"));
}

#[test]
fn nominal_type_origins_keep_bindings_without_retaining_execution_parents() {
    let mut runtime = Runtime::default();
    let layout = layout_fixtures::layout(&mut runtime, "Record", &[]);
    let nominal = Ty::structure(NominalTy {
        declaration: layout.layout().declaration.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let parameter = binder(layout.layout().declaration.clone());
    let argument = runtime
        .resolve_type_arguments(layout.module(), slice::from_ref(&nominal))
        .unwrap()
        .pop()
        .unwrap();
    runtime.collect_garbage().unwrap();
    let before = runtime.memory.stats().objects;
    let execution = runtime.memory.enter_execution(&runtime.resources).unwrap();
    let group = runtime
        .alloc_operation_group(execution, vec![], &[])
        .unwrap();
    let mut parent =
        EnvironmentRecord::new(layout.module(), vec![parameter.clone()], vec![argument]).unwrap();
    parent.add_receiver(group.record()).unwrap();
    let parent = runtime
        .alloc_environment(
            execution,
            parent,
            &[MetadataSource::AdmittedOperations(&group)],
        )
        .unwrap();
    let parent_source = parent.source();
    let mut child = EnvironmentRecord::new(layout.module(), vec![], vec![]).unwrap();
    child.include(Some(parent.facts().clone())).unwrap();
    let child = runtime
        .alloc_environment(
            execution,
            child,
            &[MetadataSource::AdmittedEnvironment(&parent)],
        )
        .unwrap();
    let child_source = child.source();
    let expression = Ty::tuple(vec![parameter.as_type()]);
    let retained = runtime
        .type_arguments(
            layout.module(),
            Some(child.facts().types.clone()),
            &[expression],
        )
        .unwrap()
        .pop()
        .unwrap();
    assert!(retained.has_origin());
    let cached_element = retained.parameter(&runtime, layout.module(), 0).unwrap();
    assert_eq!(runtime.memory.stats().objects, before + 3);
    drop((child, parent, group));
    runtime
        .memory
        .retire_execution(&runtime.resources, execution)
        .unwrap();
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.memory.stats().objects, before);
    let retained = thread::spawn(move || retained).join().unwrap();
    runtime
        .memory
        .scope(&runtime.resources, |cx, roots| {
            ExecutionRoots::with(roots, cx, |slots| {
                assert!(slots.dependency(parent_source).is_err());
                assert!(slots.dependency(child_source).is_err());
                Ok(())
            })
        })
        .unwrap();
    let record = runtime.alloc_struct(layout.clone(), &[]).unwrap();
    let tuple = runtime
        .memory
        .scope(&runtime.resources, |cx, _| {
            let record = record.get(cx)?;
            let tuple = TupleObject::alloc(cx, &[record])?;
            ScopedValue::managed(tuple).retain(cx)
        })
        .unwrap();
    assert_eq!(retained.ty(), &Ty::tuple(vec![nominal.clone()]));
    assert!(value_check::matches_rooted(&mut runtime, layout.module(), &retained, &tuple).unwrap());
    let element = retained.parameter(&runtime, layout.module(), 0).unwrap();
    assert_eq!(element.ty(), &nominal);
    assert!(value_check::matches_rooted(&mut runtime, layout.module(), &element, &record).unwrap());
    assert!(
        value_check::matches_rooted(&mut runtime, layout.module(), &cached_element, &record)
            .unwrap()
    );
}

#[test]
fn immutable_runtime_descriptors_are_send_and_sync() {
    fn shareable<T: Send + Sync>() {}
    shareable::<TypeArgument>();
    shareable::<TypeBindings>();
    shareable::<TypeEnvironment>();
    shareable::<ScopedSignature>();
    shareable::<OperationBindings>();
    shareable::<StructLayoutRef>();
    shareable::<EnumVariantRef>();
    shareable::<StorageType>();
    shareable::<StoredCallable>();
}
