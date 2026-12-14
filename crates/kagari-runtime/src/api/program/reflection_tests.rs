use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::exports::path::PublicPathError;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::{engine::Engine, tests::stripped},
    code::{
        reflection::TypeMetadataError::{
            Arity, MissingApplication, NonConcrete, NotStruct, OpenAlias, Path,
        },
        tests::authored,
    },
    vm::RuntimeLimits,
};

use super::{BindError, Program};

const URI: &str = "compact-kernel-reflection.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-reflection.kgr");

fn program(cancel: &CancellationToken) -> Program {
    Engine::default()
        .link(stripped(authored(URI, SOURCE, cancel), cancel), cancel)
        .unwrap()
}

#[test]
fn compact_reflection_uses_verified_exports_and_exact_applications() {
    let program = program(&CancellationToken::default());
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let bool_ty = Ty::builtin(BuiltinType::Bool);
    let closed = program.public_type("api::IntCell", &[]).unwrap();
    let TyKind::Struct(nominal) = closed.ty.kind() else {
        panic!("expected the canonical script struct");
    };
    assert!(nominal.declaration.module().path_eq(&["hidden"]));
    assert_eq!(nominal.declaration.name(), Some("Cell"));
    assert_eq!(nominal.arguments.as_slice(), slice::from_ref(&i32_ty));
    assert_eq!(
        program.public_type("mirror::again::api::Cell", slice::from_ref(&i32_ty)),
        Ok(closed.clone())
    );
    let fields: Vec<_> = closed
        .fields
        .iter()
        .map(|field| (field.name.as_str(), &field.ty, field.mutable))
        .collect();
    assert_eq!(
        fields,
        [("value", &i32_ty, true), ("ready", &bool_ty, false)]
    );

    for (path, args, error) in [
        ("absent::", vec![], Path(PublicPathError::InvalidPath)),
        ("hidden::Cell", vec![], Path(PublicPathError::NotFound)),
        (
            "api::selected",
            vec![],
            Path(PublicPathError::WrongTargetKind),
        ),
        ("api::Count", vec![], NotStruct),
        ("api::Open", vec![i32_ty.clone()], OpenAlias),
        (
            "api::Cell",
            vec![],
            Arity {
                expected: 1,
                actual: 0,
            },
        ),
        (
            "api::IntCell",
            vec![i32_ty.clone()],
            Arity {
                expected: 0,
                actual: 1,
            },
        ),
        ("api::Cell", vec![Ty::unknown()], NonConcrete),
        ("api::Cell", vec![bool_ty], MissingApplication),
    ] {
        assert_eq!(program.public_type(path, &args), Err(error), "{path}");
    }

    let function = program.function_metadata("first").unwrap();
    assert_eq!(
        program.function_metadata("mirror::selected"),
        Ok(function.clone())
    );
    assert!(function.declaration.module().path_eq(&["hidden"]));
    assert_eq!(function.signature.name, "first");
    let [param] = function.signature.params.as_slice() else {
        panic!("expected one declared parameter");
    };
    assert_eq!(param.name, "value");
    assert_eq!(param.ty, i32_ty);
    assert_eq!(function.signature.return_type, i32_ty);
    assert_eq!(
        program.function_metadata("main"),
        Err(PublicPathError::NotFound)
    );
    assert_eq!(
        program.function_metadata("api::Cell"),
        Err(PublicPathError::WrongTargetKind)
    );
    let generic = program.function_metadata("api::identity").unwrap();
    assert_eq!(generic.signature.generic_params.len(), 1);
    assert!(generic.signature.return_type.contains_parameter());
    assert!(matches!(
        program.bind::<(i32,), i32>("api::identity"),
        Err(BindError::Missing)
    ));
    assert!(matches!(
        program.bind::<(u32,), i32>("api::selected"),
        Err(BindError::Signature)
    ));
}

#[test]
fn compact_reflection_follows_committed_aliases_without_retargeting_retained_bindings() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let saved = program.function_metadata("api::selected").unwrap();
    let applied = program.public_type("api::IntCell", &[]).unwrap();
    let retained = program.bind::<(i32,), i32>("api::selected").unwrap();
    let shared = program.into_shared();
    let replacement = SOURCE.replace("hidden::first as selected", "hidden::second as selected");
    let update = shared
        .prepare_update(authored(URI, &replacement, &cancel), &cancel)
        .unwrap();
    assert_eq!(
        shared.function_metadata("mirror::selected"),
        Ok(saved.clone())
    );
    shared.publish(update).unwrap();

    let current = shared.function_metadata("mirror::selected").unwrap();
    assert_eq!(current, shared.function_metadata("second").unwrap());
    assert_ne!(current.declaration, saved.declaration);
    assert_eq!(shared.function_metadata("first"), Ok(saved));
    assert_eq!(shared.public_type("mirror::IntCell", &[]), Ok(applied));
    let mut runtime = shared.runtime(RuntimeLimits::default());
    let rebound = shared.bind::<(i32,), i32>("api::selected").unwrap();
    assert_eq!(
        runtime.call_with_cancel(retained, (10,), &cancel).unwrap(),
        11
    );
    assert_eq!(
        runtime.call_with_cancel(rebound, (10,), &cancel).unwrap(),
        12
    );
}
