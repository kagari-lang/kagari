use super::*;
use crate::{
    Runtime,
    execution::roots::ExecutionRoots,
    frame::types::{arguments::TypeArgument, bindings::TypeBindings, compatibility::TypeView},
    module::VerifiedProgram,
    native::{builder::ModuleBuilder, typed::NativeContext},
    test_support::authored::{self, ProviderSource},
    value::carriers::RootedValue,
    value_check,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{artifact::KbcArtifact, program::verified::VerifiedBytecodeProgram};
use kagari_compiler::{
    bytecode::lower_program_to_bytecode, source::program::lower_program_with_demands,
};
use kagari_exec::exec_types::PublicItem;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::SourceDatabase;
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use std::{iter, slice, sync::Arc};

fn compile_owner(
    analysis: &mut SemanticDb,
    sources: &mut SourceDatabase,
    text: &str,
    providers: &[ProviderSource<'_>],
) -> VerifiedBytecodeProgram {
    let (input, root) = authored::input(sources, "interface-authority.kgr", text, providers);
    let snapshot = analysis.snapshot(input, &Default::default()).unwrap();
    let checked = snapshot.check_program(root, &Default::default()).unwrap();
    let input = authored::admit(&checked, providers);
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    lower_program_to_bytecode(&mir, &Default::default()).unwrap()
}

fn fixture() -> (Runtime, VerifiedProgram, DefinitionId, DefinitionId) {
    let mut provider = ModuleBuilder::new("authority::bindings", &Default::default()).unwrap();
    let mut shared = provider.define_trait("Shared").unwrap();
    shared.type_parameter("T").unwrap();
    shared.finish().unwrap();
    let provider = provider.finish().unwrap();
    let mut analysis = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("interface-authority.kgr", ModuleIdentity::root("authority"))
        .unwrap();
    let baseline = compile_owner(
        &mut analysis,
        &mut sources,
        include_str!("../../../tests/fixtures/native/interface-authority-baseline.kgr"),
        &[],
    );
    let owner = &baseline.program().modules[baseline.program().root.index()].identity;
    let seed = provider
        .catalog()
        .with_verified_modules(&baseline, [owner])
        .unwrap();
    let path = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "Counter", 0)
        .unwrap();
    let mut reference = ModuleBuilder::new("authority::reference", &seed).unwrap();
    reference.reference_trait(&path).unwrap();
    let reference = reference.finish().unwrap();
    assert_eq!(
        reference
            .required_source_traits()
            .iter()
            .collect::<Vec<_>>(),
        [&path]
    );
    let bytecode = compile_owner(
        &mut analysis,
        &mut sources,
        include_str!("../../../tests/fixtures/native/interface-authority.kgr"),
        &[(
            &provider,
            include_str!("../../../tests/fixtures/providers/shared-trait.kgr"),
        )],
    );
    let artifact =
        KbcArtifact::from_verified(bytecode, Default::default(), &Default::default()).unwrap();
    let bytes = artifact.to_bytes().unwrap();
    drop((artifact, baseline, analysis, sources));

    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();
    let adopted = KbcArtifact::from_bytes(&bytes).unwrap();
    let verified = adopted
        .into_verified(&Default::default(), &Default::default())
        .unwrap();
    let prepared = VerifiedProgram::from_bytecode(verified.into_bytecode());

    let script = &prepared.modules()[prepared.root().index()];
    let root = DefinitionId::root(script.identity.clone()).ok().unwrap();
    let counter = root
        .child(DefinitionKind::Trait, "Counter", 0)
        .ok()
        .unwrap();
    let shared = provider.trait_id("Shared").unwrap();
    reference.install(&mut runtime).unwrap();
    // The compiled owner is a requirement, never an installed native trait.
    let catalog = &runtime.native_entries.catalog;
    assert!(catalog.traits.get(&counter).is_none());
    assert!(!catalog.contains_module(counter.module()));
    assert!(catalog.contains_module(shared.module()));
    // An empty native provider cannot replace the independently selected source owner.
    let identity = &script.identity;
    let name = iter::once(identity.package().as_str())
        .chain(identity.segments())
        .collect::<Vec<_>>()
        .join("::");
    let collision = ModuleBuilder::new(&name, &Default::default())
        .unwrap()
        .finish()
        .unwrap()
        .install(&mut runtime)
        .unwrap_err();
    assert!(
        collision
            .to_string()
            .contains("conflicting verified/native module origin")
    );
    assert!(!runtime.native_entries.catalog.contains_module(identity));
    assert!(!runtime.native_entries.owned_traits.contains(&counter));
    assert!(runtime.native_entries.owned_traits.contains(&shared));
    (runtime, prepared, counter, shared)
}

fn trait_type(declaration: DefinitionId, arguments: Vec<Ty>) -> Ty {
    Ty::interface(NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    })
}

fn interface_value(
    runtime: &mut Runtime,
    owner: &ExecutableModule,
    declaration: DefinitionId,
) -> RootedValue {
    let (owner, table) = owner.members().find_map(|owner| {
        let implementation = owner.bytecode.public_items.iter().find_map(|item| match item {
            PublicItem::InterfaceTable(table) if matches!((table.trait_type).kind(), TyKind::Trait(ty) if ty.declaration == declaration) => Some(table.key.clone()),
            _ => None,
        })?;
        let table = owner.bytecode.interface_tables.iter().position(|table| table.key == implementation)?;
        Some((owner, table))
    }).unwrap();
    runtime
        .make_interface(&owner, table, &RootedValue::from(7i32))
        .unwrap()
}

fn decode_interface(
    runtime: &mut Runtime,
    owner: &ExecutableModule,
    expected: &TypeArgument,
    root: &RootedValue,
) -> Interface {
    let mut cx = ConversionContext::new(runtime, owner).unwrap();
    let value = cx.import(root).unwrap();
    cx.decode_value(expected, &value).unwrap()
}

fn assert_encoded_alias(
    runtime: &mut Runtime,
    owner: &ExecutableModule,
    expected: &TypeArgument,
    handle: Interface,
    root: &RootedValue,
) {
    let mut cx = ConversionContext::new(runtime, owner).unwrap();
    let encoded = cx.encode_value(expected, handle).unwrap();
    assert!(
        {
            let Runtime {
                memory, resources, ..
            } = cx.runtime_mut();
            memory.scope(resources, |scope, roots| {
                ExecutionRoots::with(roots, scope, |slots| {
                    let encoded = encoded.get(slots)?.object().unwrap();
                    let original = root.get(slots.scope())?.object().unwrap();
                    Ok(encoded.ptr_eq(original))
                })
            })
        }
        .unwrap()
    );
}

#[test]
fn script_interface_admission_is_installation_scoped_across_conversion_and_reload() {
    let (mut runtime, prepared, counter, _) = fixture();
    let left_program = runtime
        .load_verified_program("same", prepared.clone())
        .unwrap();
    let right_program = runtime
        .load_verified_program("same", prepared.clone())
        .unwrap();
    let left = runtime.select_program(&left_program).unwrap();
    let right = runtime.select_program(&right_program).unwrap();
    assert!(!left.is_shared_native_trait(&counter));
    assert!(!right.is_shared_native_trait(&counter));
    let ty = trait_type(counter.clone(), vec![]);
    let left_argument = runtime
        .resolve_type_arguments(&left, slice::from_ref(&ty))
        .unwrap()
        .remove(0);
    let right_argument = runtime
        .resolve_type_arguments(&right, slice::from_ref(&ty))
        .unwrap()
        .remove(0);
    assert!(left_argument.has_origin());
    assert_ne!(
        left_argument.identity(&left),
        right_argument.identity(&right)
    );
    assert!(
        !left_argument
            .view(&right)
            .compatible(right_argument.view(&right))
    );
    let value = interface_value(&mut runtime, &left, counter);
    let handle = decode_interface(&mut runtime, &left, &left_argument, &value);
    assert!(!value_check::matches_rooted(&mut runtime, &right, &right_argument, &value).unwrap());
    {
        let mut cx = ConversionContext::new(&mut runtime, &right).unwrap();
        let value = cx.import(&value).unwrap();
        assert!(
            cx.decode_value::<Interface>(&right_argument, &value)
                .is_err()
        );
    }
    assert!(
        ConversionContext::new(&mut runtime, &right)
            .unwrap()
            .encode_value(&right_argument, handle.clone())
            .is_err()
    );
    let accept = runtime
        .bind_function::<(Interface,), i32>(&right_program.root(), "accept")
        .unwrap();
    let mut context = NativeContext::with_invoker(&mut runtime, &right, |_, _, _, _, _| {
        panic!("cross-installation interface reached script execution")
    })
    .unwrap();
    let error = accept.call(&mut context, (handle.clone(),)).unwrap_err();
    assert!(error.to_string().contains("interface view differs"));
    drop(context);

    let staged = runtime
        .stage_reload_verified_program(&left_program, None, prepared)
        .unwrap();
    runtime.publish_staged_reload(staged).unwrap();
    let current = runtime.select_program(&left_program).unwrap();
    let fresh = runtime
        .resolve_type_arguments(&current, slice::from_ref(&ty))
        .unwrap()
        .remove(0);
    assert_ne!(left_argument.identity(&left), fresh.identity(&current));
    assert!(left_argument.view(&left).compatible(fresh.view(&current)));
    assert!(value_check::matches_rooted(&mut runtime, &current, &fresh, &value).unwrap());
    assert_encoded_alias(&mut runtime, &current, &fresh, handle, &value);
    assert!(!value_check::matches_rooted(&mut runtime, &right, &right_argument, &value).unwrap());
}

#[test]
fn shared_native_interfaces_keep_nested_script_trait_provenance() {
    let (mut runtime, prepared, counter, shared) = fixture();
    let left_program = runtime
        .load_verified_program("same", prepared.clone())
        .unwrap();
    let right_program = runtime.load_verified_program("same", prepared).unwrap();
    let left = runtime.select_program(&left_program).unwrap();
    let right = runtime.select_program(&right_program).unwrap();
    assert!(left.is_shared_native_trait(&shared));
    assert!(right.is_shared_native_trait(&shared));
    let scalar = Ty::builtin(BuiltinType::I32);
    let ty = trait_type(shared.clone(), vec![scalar.clone()]);
    let left_argument = runtime
        .resolve_type_arguments(&left, slice::from_ref(&ty))
        .unwrap()
        .remove(0);
    let right_argument = runtime
        .resolve_type_arguments(&right, slice::from_ref(&ty))
        .unwrap()
        .remove(0);
    assert_eq!(
        left_argument.identity(&left),
        right_argument.identity(&right)
    );
    assert!(
        left_argument
            .view(&left)
            .compatible(right_argument.view(&right))
    );
    assert!(TypeView::new(&scalar, &left, None).compatible(TypeView::new(&scalar, &right, None)));
    let value = interface_value(&mut runtime, &left, shared.clone());
    let handle = decode_interface(&mut runtime, &left, &left_argument, &value);
    assert!(value_check::matches_rooted(&mut runtime, &right, &right_argument, &value).unwrap());
    assert_encoded_alias(&mut runtime, &right, &right_argument, handle, &value);

    let script = trait_type(counter, vec![]);
    let nested = trait_type(shared.clone(), vec![Ty::array(Box::new(script.clone()))]);
    let left_nested = runtime
        .resolve_type_arguments(&left, slice::from_ref(&nested))
        .unwrap()
        .remove(0);
    let right_nested = runtime
        .resolve_type_arguments(&right, slice::from_ref(&nested))
        .unwrap()
        .remove(0);
    assert_ne!(left_nested.identity(&left), right_nested.identity(&right));
    assert!(
        !left_nested
            .view(&left)
            .compatible(right_nested.view(&right))
    );
    assert!(left_nested.validate_for(&runtime, &right).is_err());
    let parameter = GenericParam {
        owner: (&shared).into(),
        position: 0,
    };
    let script_argument = runtime
        .resolve_type_arguments(&left, &[script])
        .unwrap()
        .remove(0);
    let bindings =
        Arc::new(TypeBindings::new(&left, vec![parameter.clone()], vec![script_argument]).unwrap());
    let lexical = trait_type(shared, vec![Ty::array(Box::new(parameter.as_type()))]);
    assert!(
        runtime
            .type_arguments(&right, Some(bindings), &[lexical])
            .is_err()
    );
}
