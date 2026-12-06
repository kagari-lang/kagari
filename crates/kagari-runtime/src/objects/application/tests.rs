use crate::{
    Runtime,
    error::RuntimeError,
    execution_metadata::applications::ApplicationRecord,
    module::{ExecutableModule, InstalledProgram, entry::ProgramEntry},
    native::{
        binding::{Codec, NativeBinding},
        builder::ModuleBuilder,
        catalog::DeclarationCatalog,
        declarations::{CallableRequirement, MethodDecl},
        module::NativeModule,
        types::Type,
    },
    test_support::{authored, bytecode::load_bytecode},
    value::{carriers::RootedValue, view::ValueView},
};
use kagari_exec::exec_types::PublicItem;
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn fixed_slots_and_explicit_function_applications_keep_concrete_signatures() {
    let source = include_str!("../../../tests/fixtures/metadata/application-generics.kgr");
    let code = authored::compile("fixed-applications.kgr", source, &[]).into_unverified();
    let mut runtime = Runtime::default();
    let program = load_bytecode(&mut runtime, "fixed-applications", code).unwrap();
    let old = runtime.select_program(&program).unwrap();
    let (table, _) = old
        .bytecode
        .interface_tables
        .iter()
        .enumerate()
        .find(|(_, table)| {
            table
                .methods
                .iter()
                .any(|slot| slot.method.name() == Some("forward"))
        })
        .unwrap();
    let receiver = runtime
        .make_interface(&old, table, &RootedValue::from(1i32))
        .unwrap();
    let description = runtime.interface_description(&receiver).unwrap();
    let method = runtime
        .resolve_interface_method_slot(&receiver, description.interface_type(), 0)
        .unwrap();
    let protected = method.sources().unwrap();
    let application = method.invocation.application.as_ref().unwrap();
    let facts = runtime
        .application_record_in(&protected, application.id())
        .unwrap();
    let ApplicationRecord::Semantic(facts) = facts.as_ref() else {
        panic!("fixed slot must retain its scoped signature");
    };
    assert!(facts.scoped_signature.as_ref().unwrap().result.has_origin());
    assert!(
        runtime
            .validate_interface_method_result(&method, &RootedValue::from(7i32))
            .is_err()
    );

    let keep = old
        .bytecode
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::Function(function) if function.signature.name == "keep" => {
                Some(&function.signature)
            }
            _ => None,
        })
        .unwrap();
    let declaration = old
        .bytecode
        .functions
        .iter()
        .filter_map(|function| function.identity.as_ref())
        .find(|identity| identity.declaration.name() == Some(keep.name.as_str()))
        .unwrap()
        .declaration
        .clone();
    let i32_arg = runtime
        .resolve_type_arguments(&old, &[Ty::builtin(BuiltinType::I32)])
        .unwrap();
    let i64_arg = runtime
        .resolve_type_arguments(&old, &[Ty::builtin(BuiltinType::I64)])
        .unwrap();
    let function = runtime
        .bind_function_application_declaration::<(i32,), i32>(
            &program.root(),
            &declaration,
            &i32_arg,
        )
        .unwrap();
    assert!(
        runtime
            .bind_function_application_declaration::<(i64,), i64>(
                &program.root(),
                &declaration,
                &i64_arg
            )
            .is_err()
    );
    let pinned = function.prepare_call(&mut runtime).unwrap();
    let candidate = runtime
        .stage_reload_verified_program(&program, None, old.verified_program().clone())
        .unwrap();
    runtime.publish_staged_reload(candidate).unwrap();
    let current = runtime.select_program(&program).unwrap();
    assert_eq!(pinned.owner().key(), old.key());
    assert_eq!(
        function.prepare_call(&mut runtime).unwrap().owner().key(),
        current.key()
    );
    assert_eq!(
        method
            .admit(&mut runtime)
            .unwrap()
            .implementation(&mut runtime)
            .unwrap()
            .key(),
        current.key()
    );
    drop((pinned, method, receiver));
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(old.key()).is_none());
}

fn load_source(
    source: &str,
    provider: &NativeModule,
    signature: &str,
) -> (Runtime, InstalledProgram, ExecutableModule) {
    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();
    let code =
        authored::compile_in_package("group.kgr", source, "example", &[(provider, signature)])
            .into_unverified();
    let loaded_program = load_bytecode(&mut runtime, "group", code).unwrap();
    let loaded = runtime.select_program(&loaded_program).unwrap();
    (runtime, loaded_program, loaded)
}

#[test]
fn concrete_native_default_links_its_selected_script_callback() {
    let mut module =
        ModuleBuilder::new("example::defaults", &DeclarationCatalog::default()).unwrap();
    let mut declaration = module.define_trait("Read").unwrap();
    declaration
        .define_method(MethodDecl::instance("read").returns(Type::i32()))
        .unwrap();
    let read = declaration.finish().unwrap();
    let mut declaration = module.define_trait("Repeat").unwrap();
    let twice = declaration
        .define_method(MethodDecl::instance("twice").returns(Type::i32()))
        .unwrap();
    // The native import must link the selected Script callback for this application.
    let selected = declaration
        .method(&twice, |method| {
            let item = method.type_parameter("T")?.ty();
            method.parameter("item", item.clone())?;
            method.bound(item.clone(), read.apply([])?)?;
            method.requires(CallableRequirement::method(item, read.method("read")?)?)
        })
        .unwrap();
    declaration
        .bind(
            twice,
            NativeBinding::new(
                vec![Codec::Value, Codec::Value],
                Codec::Exact(Type::i32()),
                move |cx| {
                    let item = cx.argument(1)?;
                    let target = cx.selected(&selected)?;
                    let Some(value) = cx.call_values(target, &[item])?.as_i32() else {
                        return Err(RuntimeError::module_validation("checked Read result"));
                    };
                    Ok(ValueView::from(value * 2))
                },
            ),
        )
        .unwrap();
    declaration.finish().unwrap();
    let module = module.finish().unwrap();
    let (mut runtime, program, loaded) = load_source(
        include_str!("../../../tests/fixtures/metadata/native-application.kgr"),
        &module,
        include_str!("../../../tests/fixtures/providers/application-defaults.kgr"),
    );
    let result = runtime
        .execute_module(&loaded, ProgramEntry::Main, runtime.execution_options())
        .unwrap();
    assert_eq!(result.return_value.as_i32(), Some(14));
    assert!(
        loaded
            .members()
            .any(|owner| owner.bytecode.native_imports.iter().any(|import| {
                import
                    .callables
                    .iter()
                    .any(|call| call.requirement.member.name() == Some("read"))
            }))
    );
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
    let candidate = runtime
        .stage_reload_verified_program(&program, None, loaded.verified_program().clone())
        .unwrap();
    runtime.publish_staged_reload(candidate).unwrap();
    let current = runtime.select_program(&program).unwrap();
    assert_eq!(
        runtime
            .execute_module(&current, ProgramEntry::Main, runtime.execution_options())
            .unwrap()
            .return_value
            .as_i32(),
        Some(14)
    );
    runtime.collect_garbage().unwrap();
    assert!(runtime.modules().loaded(loaded.key()).is_none());
}
