use crate::namespaces;
use crate::test_library;
use kagari_common::identity::{DefinitionKind, ModuleIdentity};

use kagari_contract::declarations::module::{ImplDecl, ModuleDecl};
use kagari_runtime::{
    Runtime,
    native::{
        binding::{Codec, NativeResult},
        builder::ModuleBuilder,
        context::NativeCall,
        declarations::{FunctionDecl, MethodDecl},
        types::Type,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn add(_cx: &mut NativeCall<'_>, left: i32, right: i32) -> NativeResult<i32> {
    Ok(left + right)
}

#[test]
fn ordinary_rust_binding_keeps_explicit_kagari_signature() {
    let mut module = ModuleBuilder::new("example::math", test_library::catalog()).unwrap();
    let function = module
        .define_function(
            FunctionDecl::new("add")
                .parameter("left", Type::i32())
                .parameter("right", Type::i32())
                .returns(Type::i32()),
        )
        .unwrap();
    module.bind(function, add).unwrap();
    let module = module.finish().unwrap();
    module.install(&mut Runtime::default()).unwrap();
    let [function] = module.declaration().functions.as_slice() else {
        panic!("one registered function")
    };
    let signature = &function.signature;
    assert_eq!(signature.name, "add");
    assert_eq!(signature.return_type, Ty::Builtin(BuiltinType::I32));
    assert_eq!(
        signature
            .params
            .iter()
            .map(|param| (param.name.as_str(), &param.ty))
            .collect::<Vec<_>>(),
        [
            ("left", &Ty::Builtin(BuiltinType::I32)),
            ("right", &Ty::Builtin(BuiltinType::I32))
        ],
    );
}

#[test]
fn builtin_inherent_methods_require_the_language_owner_even_for_raw_declarations() {
    let string = Ty::Builtin(BuiltinType::String);
    let mut owner = ModuleDecl::new(namespaces::module("std", "string").unwrap());
    assert!(owner.owns_inherent_receiver(&string, &namespaces::receiver_owner));
    owner.implementations.push(ImplDecl {
        generic_params: vec![],
        bounds: vec![],
        trait_type: None,
        for_type: string.clone(),
        methods: vec![],
    });
    owner.validate(&namespaces::receiver_owner).unwrap();
    owner.identity = ModuleIdentity::single_file("foreign.kgr");
    assert!(!owner.owns_inherent_receiver(&string, &namespaces::receiver_owner));
    assert!(owner.validate(&namespaces::receiver_owner).is_err());

    let mut foreign = ModuleBuilder::new("example::foreign", test_library::catalog()).unwrap();
    let error = foreign
        .implement(Type::scalar(BuiltinType::String), |group| {
            group.inherent_impl(|_| Ok(()))
        })
        .unwrap_err();
    assert!(error.to_string().contains("defining module"));
}

#[test]
fn trait_groups_bind_declared_members_and_associated_outputs() {
    let mut module = ModuleBuilder::new("example::traits", test_library::catalog()).unwrap();
    let mut trait_builder = module.define_trait("Measure").unwrap();
    let output = trait_builder.associated_type("Output", []).unwrap();
    trait_builder
        .define_method(MethodDecl::instance("measure").returns(output))
        .unwrap();
    let measure = trait_builder.finish().unwrap();
    module
        .implement(Type::i32(), |implementation| {
            implementation.receiver_codec(Codec::Exact(Type::i32()))?;
            implementation.trait_impl(measure.apply([])?, |methods| {
                methods.associated_type("Output", Type::u64())?;
                methods.bind(
                    "measure",
                    |_cx: &mut NativeCall<'_>, value: i32| -> NativeResult<usize> {
                        Ok(value as usize)
                    },
                )
            })
        })
        .unwrap();
    let module = module.finish().unwrap();
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    assert!(module.install(&mut runtime).is_err());
    let [implementation] = module.declaration().implementations.as_slice() else {
        panic!("one registered implementation")
    };
    let interface = implementation.trait_type.as_ref().unwrap();
    let member = interface
        .declaration
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    assert_eq!(
        interface.associated_types[&member],
        Ty::Builtin(BuiltinType::U64)
    );
}
