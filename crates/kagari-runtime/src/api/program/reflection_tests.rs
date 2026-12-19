use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Directory, Part, Patch},
    program::{
        CompactProgram, ModuleRef,
        contract::{ExportTarget, Row},
    },
};
use kagari_exec::exports::path::PublicPathError;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::{
        engine::Engine,
        tests::{assert_export_collision, stripped},
    },
    code::{
        reflection::TypeMetadataError::{Arity, MissingApplication, NonConcrete, NotStruct, Path},
        tests::{authored, patch},
    },
    vm::RuntimeLimits,
};

use super::{BindError, Program, Update};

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
        (
            "api::Open",
            vec![i32_ty.clone()],
            Path(PublicPathError::NotFound),
        ),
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
    assert_eq!(function.name.as_deref(), Some("first"));
    assert_eq!(function.parameters, [Some(String::from("value"))]);
    assert_eq!(
        function.signature.params.as_slice(),
        slice::from_ref(&i32_ty)
    );
    assert_eq!(function.signature.result, i32_ty);
    assert_eq!(
        program.function_metadata("main"),
        Err(PublicPathError::NotFound)
    );
    assert_eq!(
        program.function_metadata("api::Cell"),
        Err(PublicPathError::WrongTargetKind)
    );
    assert_eq!(
        program.function_metadata("api::identity"),
        Err(PublicPathError::NotFound)
    );
    let generic = program
        .function_metadata_with_types("api::identity", slice::from_ref(&i32_ty))
        .unwrap();
    assert_eq!(generic.arguments.as_slice(), slice::from_ref(&i32_ty));
    assert_eq!(generic.signature.result, i32_ty);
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
    let mut runtime = shared.runtime(RuntimeLimits::default());
    assert_eq!(
        runtime.call_with_cancel(retained, (10,), &cancel).unwrap(),
        11
    );
    let replacement = SOURCE
        .replace(
            "hidden::first as selected;",
            "hidden::first as selected; pub use crate::hidden::second as added;",
        )
        .replace("value + 1", "value + 3");
    let update = Update(patch::edit(
        &shared.patch_base().0,
        URI,
        SOURCE,
        &replacement,
        &cancel,
    ));
    assert_eq!(
        shared.function_metadata("mirror::added"),
        Err(PublicPathError::NotFound)
    );
    assert_eq!(
        shared.function_metadata("mirror::selected"),
        Ok(saved.clone())
    );
    shared.publish(update).unwrap();

    assert_eq!(
        shared.function_metadata("mirror::selected"),
        Ok(saved.clone())
    );
    let current = shared.function_metadata("mirror::added").unwrap();
    assert_eq!(current, shared.function_metadata("second").unwrap());
    assert_ne!(current.declaration, saved.declaration);
    assert_eq!(shared.function_metadata("first"), Ok(saved));
    assert_eq!(shared.public_type("mirror::IntCell", &[]), Ok(applied));
    let rebound = shared.bind::<(i32,), i32>("api::selected").unwrap();
    assert_eq!(
        runtime.call_with_cancel(retained, (10,), &cancel).unwrap(),
        13
    );
    assert_eq!(
        runtime.call_with_cancel(rebound, (10,), &cancel).unwrap(),
        13
    );
    let added = shared.bind::<(i32,), i32>("api::added").unwrap();
    assert_eq!(runtime.call_with_cancel(added, (10,), &cancel).unwrap(), 12);
}

#[test]
fn changing_a_type_or_data_alias_is_valid_only_for_a_new_installation() {
    let cancel = CancellationToken::default();
    let shared = program(&cancel).into_shared();
    let retained = shared.bind::<(i32,), i32>("api::selected").unwrap();
    let saved = shared.public_type("api::IntCell", &[]).unwrap();
    let mut runtime = shared.runtime(RuntimeLimits::default());
    for (name, from, to) in [
        (
            "IntCell",
            "IntCell = crate::hidden::Cell<i32>",
            "IntCell = crate::hidden::Twin<i32>",
        ),
        (
            "IntCell",
            "IntCell = crate::hidden::Cell<i32>",
            "IntCell = crate::hidden::Cell<u32>",
        ),
        ("MAX", "LIMIT as MAX", "OTHER as MAX"),
        ("START", "LEFT as START", "RIGHT as START"),
    ] {
        let source = SOURCE.replace(from, to).replace("value + 1", "value + 4");
        let candidate = authored(URI, &source, &cancel);
        let mut retarget = alias_patch(&candidate, name);
        let fresh = Engine::default()
            .link(stripped(candidate, &cancel), &cancel)
            .unwrap();
        let next = fresh.bind::<(i32,), i32>("api::selected").unwrap();
        assert_eq!(
            fresh
                .runtime(RuntimeLimits::default())
                .call_with_cancel(next, (10,), &cancel)
                .unwrap(),
            14
        );
        assert_export_collision(&shared, &retarget, &cancel);
        // The same type or data target is admissible under an unused name.
        retarget.modules[0].module.exports[0].name = "additional".into();
        patch::prepare(&shared.patch_base().0, &retarget, &cancel).unwrap();
        assert_eq!(shared.public_type("api::IntCell", &[]), Ok(saved.clone()));
        assert_eq!(
            runtime.call_with_cancel(retained, (10,), &cancel).unwrap(),
            11
        );
    }
}

// The binary producer supplies just one export and its installed operands.
// Rows in the cold program belong to a different numbering domain.
fn alias_patch(candidate: &CompactProgram, name: &str) -> Patch {
    let module = |name| {
        candidate
            .modules
            .iter()
            .find(|m| m.identity.path_eq(&[name]))
            .unwrap()
    };
    let api = module("api");
    let hidden = module("hidden");
    let mut owner = Part::new(api.identity.clone());
    let mut supplier = Part::new(hidden.identity.clone());
    let mut export = api.exports.iter().find(|e| e.name == name).unwrap().clone();
    let target = ModuleRef::new(1);
    match &mut export.target {
        ExportTarget::Type { .. } => {}
        ExportTarget::Constant(row) => {
            assert!(
                hidden
                    .exports
                    .iter()
                    .any(|e| e.name == "OTHER" && e.target == ExportTarget::Constant(*row))
            );
            supplier.public_constants.push("OTHER".into());
            *row = Row::new(target, 0);
        }
        ExportTarget::Static(row) => {
            let cell = &hidden.statics[row.index as usize];
            assert_eq!(cell.contract.declaration.name(), Some("RIGHT"));
            supplier
                .cell_refs
                .push(Directory::cell_key(&cell.contract.declaration, &cell.arguments).unwrap());
            *row = Row::new(target, 0);
        }
        other => panic!("unexpected alias {other:?}"),
    }
    owner.module.exports.push(export);
    Patch {
        modules: vec![owner, supplier],
        ..Patch::default()
    }
}
