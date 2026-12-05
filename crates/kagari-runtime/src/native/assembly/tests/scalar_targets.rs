//! Scalar declarations own checked targets; Rust algorithm reuse is not target sharing.
#[cfg(test)]
use crate::test_support::{authored, bytecode::load_bytecode};
use crate::{
    Runtime,
    frame::driver::ReturnAction,
    module::ExecutableModule,
    native::{
        assembly::{ModuleAssembly, ModuleDefinition, ModuleSetBuilder, authoring::PendingBinding},
        binding::{Codec, NativeBinding, NativeResult},
        catalog::DeclarationCatalog,
        context::{NativeCall, ScriptCall},
        conversion::arguments::ArgumentValues,
        declarations::MethodDecl,
        module::NativeModule,
        types::Type,
    },
    value::{
        place::{PublishedResult, ResultPlace},
        view::ValueView,
    },
};
use kagari_bytecode::{instruction::NativeImportId, module::CallableTarget};
use kagari_common::identity::{DefinitionKind, ModuleIdentity};
use kagari_contract::declarations::callable::CallableImplementation;
use kagari_types::ty::Ty;

// One Rust function, not two per-scalar implementations or a spelling dispatcher.
// The binding for each declaration still states its own exact conversion contract.
fn identity<'call>(cx: &mut NativeCall<'call>) -> NativeResult<ValueView<'call>> {
    cx.argument(0)
}

fn assembly(invalid_second_codec: bool) -> ModuleAssembly {
    let mut set = ModuleSetBuilder::new(&DeclarationCatalog::default()).unwrap();
    set.add(ModuleDefinition::new(
        ModuleIdentity::new("scalar_targets", ["identity"]).unwrap(),
        move |module| {
            let owner = module.definition(DefinitionKind::Trait, "Identity")?;
            let result = Type::from_semantic(Ty::SelfType(owner.clone()));
            let method =
                module.trait_method(owner, MethodDecl::instance("identity").returns(result))?;
            let interface = module.define_trait("Identity", 0, |contract| {
                contract.methods.push(method);
                Ok(())
            })?;
            for (index, scalar) in [Type::i32(), Type::i64()].into_iter().enumerate() {
                let codec = if invalid_second_codec && index == 1 {
                    Type::i32()
                } else {
                    scalar.clone()
                };
                module.trait_implementation(
                    scalar,
                    interface.apply([])?,
                    vec![(
                        "identity".into(),
                        PendingBinding::implementation(NativeBinding::new(
                            vec![Codec::Exact(codec.clone())],
                            Codec::Exact(codec),
                            identity,
                        )),
                    )],
                )?;
            }
            Ok(())
        },
    ))
    .unwrap();
    set.finish().unwrap()
}

fn no_script_reentry<'result>(
    _: &mut Runtime,
    _: &ExecutableModule,
    _: ScriptCall<'_, '_>,
    _: ArgumentValues<'_>,
    _: ResultPlace<'result>,
) -> NativeResult<PublishedResult<'result>> {
    panic!("scalar identity does not reenter script")
}

#[test]
fn distinct_scalar_impls_reuse_one_algorithm_without_merging_checked_or_applied_targets() {
    let assembly = assembly(false);
    let snapshot = assembly.declarations();
    let module = &snapshot.modules()[0];

    let declarations = module.native_declarations().unwrap();
    assert_eq!(module.implementations.len(), 2);
    assert_eq!(declarations.len(), 2);
    assert_ne!(declarations[0].declaration, declarations[1].declaration);
    for (declaration, scalar) in declarations.iter().zip([Type::i32(), Type::i64()]) {
        assert_eq!(declaration.function.signature.name, "identity");
        assert_eq!(declaration.function.signature.params[0].ty, *scalar.abi());
        assert_eq!(declaration.function.signature.return_type, *scalar.abi());
        assert_eq!(
            declaration.function.implementation,
            CallableImplementation::Native(declaration.declaration.clone()),
            "each declaration owns its binding target even though its callback is the same Rust function"
        );
    }
    let modules = assembly.into_modules().unwrap();
    assert_eq!(
        modules[0].declaration().native_declarations().unwrap(),
        declarations,
        "checked module preparation must preserve both exact declaration/target contracts"
    );
    let bytecode = authored::compile(
        "scalar-targets.kgr",
        include_str!("../../../../tests/fixtures/native/scalar-targets.kgr"),
        &[(
            &modules[0],
            include_str!("../../../../tests/fixtures/providers/scalar-targets.kgr"),
        )],
    )
    .into_unverified();
    let mut runtime = Runtime::default();
    NativeModule::install_all(&modules, &mut runtime).unwrap();
    let loaded_program = load_bytecode(&mut runtime, "scalar-targets", bytecode).unwrap();
    let loaded = runtime.select_program(&loaded_program).unwrap();
    let roots = runtime.gc_stats().root_registrations;
    let mut applied = vec![];
    for (declaration, value) in declarations
        .iter()
        .zip([ValueView::from(7i32), ValueView::from(9i64)])
    {
        // Inspect the application's imports, not the provider's trait dispatch entries.
        let matches = loaded
            .bytecode
            .native_imports
            .iter()
            .enumerate()
            .filter_map(|(slot, import)| {
                (import.instance.declaration == declaration.declaration)
                    .then_some(NativeImportId::new(slot))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            matches.len(),
            1,
            "each scalar has its own compiler-selected native import"
        );
        let (owner, slot) = (&loaded, matches[0]);
        let import = &owner.bytecode.native_imports[slot.index()];
        assert_eq!(import.binding, import.instance.declaration);
        assert_eq!(
            import.signature.params,
            [declaration.function.signature.params[0].ty.clone()]
        );
        assert_eq!(
            import.signature.result,
            declaration.function.signature.return_type
        );
        assert!(import.structurally_valid());
        let linked = runtime.modules.native_binding(owner, slot).unwrap();
        assert_eq!(linked.declaration, import.instance.declaration);
        assert_eq!(linked.signature, import.signature);
        let signature = linked.type_signature().unwrap();
        assert_eq!(
            signature.params[0].ty(),
            &declaration.function.signature.params[0].ty
        );
        assert_eq!(
            signature.result.ty(),
            &declaration.function.signature.return_type
        );
        assert!(
            matches!(&linked.binding.arguments[0], Codec::Exact(ty) if ty.abi() == &declaration.function.signature.params[0].ty)
        );
        assert!(
            matches!(&linked.binding.result, Codec::Exact(ty) if ty.abi() == &declaration.function.signature.return_type)
        );
        applied.push((import.instance.clone(), import.binding.clone()));
        let mut stack_activation = runtime.enter_execution_stack(owner).unwrap();
        stack_activation
            .with(|runtime, stack| {
                stack
                    .push_callable(
                        runtime,
                        owner.clone(),
                        CallableTarget::Native(slot),
                        ArgumentValues::scalars(std::slice::from_ref(&value)),
                        None,
                    )
                    .unwrap();
                stack
                    .start_native_entry(runtime, no_script_reentry)
                    .unwrap();
                let ReturnAction::Complete(result) = stack.finish_native_return(runtime).unwrap()
                else {
                    panic!("scalar return")
                };
                assert_eq!(result.payload(), value.scalar_payload());

                Ok(())
            })
            .unwrap();
    }
    assert_ne!(
        applied[0].0, applied[1].0,
        "Rust function reuse must not merge applied identities"
    );
    assert_ne!(
        applied[0].1, applied[1].1,
        "Rust function reuse must not merge binding targets"
    );
    assert_eq!(runtime.gc_stats().root_registrations, roots);
}

#[test]
fn reusing_a_checked_scalar_callback_does_not_skip_the_second_targets_codec_check() {
    let assembly = assembly(true);
    let snapshot = assembly.declarations();
    assert_eq!(snapshot.catalog().declarations.values().count(), 2);
    let error = assembly.into_modules().expect_err(
        "the i32 callback's successful check cannot authorize an i64 target with i32 codecs",
    );
    assert!(
        error
            .to_string()
            .contains("native codec does not match the Kagari declaration"),
        "{error}"
    );
}
