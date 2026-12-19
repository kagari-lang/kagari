//! Export-only layout roots use the same source ownership and budgets as body roots.

use super::{checked, insert, stripped};
use crate::source::{
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{SourceProgramError, lower_program_with_demands},
};
use crate::tests::common::compilation;
use kagari_bytecode::program::contract::ExportTarget;
use kagari_exec::{declarations::TypeDefKind, exports::TypeExport};

use kagari_sema::{db::SemanticDb, program::ProgramCheckError};
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use rstest::rstest;

const BOUNDED_PRIVATE_APPLICATION: &str =
    include_str!("../../../tests/fixtures/type_exports/bounded-private-argument.kgr");

#[rstest]
#[case::private_argument(
    include_str!("../../../tests/fixtures/type_exports/private-argument.kgr"),
    false
)]
#[case::bounded_private_argument(BOUNDED_PRIVATE_APPLICATION, true)]
fn public_generic_layouts_keep_private_argument_contracts(
    #[case] source: &str,
    #[case] bounded: bool,
) {
    let mut sources = SourceDatabase::default();
    let root = insert(&mut sources, "root", source);
    let checked = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    let program =
        lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let decoded = stripped(&program, &Default::default());
    let decoded = decoded.program();
    let owner = &decoded.modules[decoded.root.index()];
    let exports = &program.exports().namespaces[&owner.identity];
    assert!(matches!(exports.types["Cell"], TypeExport::Declaration(_)));
    assert!(owner.exports.iter().any(|item| item.name == "Cell"
        && matches!(&item.target,ExportTarget::Type{inputs,..} if inputs.len()==1)));
    for private in ["Hidden", "Nested", "Tag"] {
        assert!(!exports.types.contains_key(private));
        assert!(
            decoded
                .modules
                .iter()
                .all(|m| m.exports.iter().all(|item| item.name != private))
        );
    }
    let mir_owner = program
        .modules()
        .iter()
        .find(|module| module.identity == owner.identity)
        .unwrap();
    let hidden = mir_owner
        .abi
        .private_types
        .iter()
        .find(|record| record.definition.name == "Hidden")
        .unwrap();
    assert_eq!(hidden.definition.kind, TypeDefKind::Struct);
    assert_eq!(hidden.declaration.module(), &owner.identity);
    if bounded {
        let nested = mir_owner
            .abi
            .private_types
            .iter()
            .find(|record| record.definition.name == "Nested")
            .unwrap();
        assert_eq!(nested.definition.kind, TypeDefKind::Enum);
        for record in [hidden, nested] {
            let parameters = &record.definition.generic_params;
            assert_eq!(parameters.len(), 1);
            assert_eq!(parameters[0].owner.authored(), Some(&record.declaration));
            assert_eq!(parameters[0].position, 0);
            let bounds = &record.definition.bounds;
            assert_eq!(bounds.len(), 1);
            assert_eq!(bounds[0].ty, parameters[0].as_type());
            assert_eq!(bounds[0].constraints.len(), 1);
        }
    }
    assert!(
        owner
            .layouts
            .iter()
            .any(|item| item.declaration() == Some(&hidden.declaration))
    );
}

#[test]
fn private_nested_argument_bounds_are_checked_before_export_lowering() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        &BOUNDED_PRIVATE_APPLICATION.replace("value: 1", "value: true"),
    );
    let error = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap_err();
    let ProgramCheckError::Diagnostics(diagnostics) = error else {
        panic!("expected checked private argument bound failure: {error:?}")
    };
    assert!(
        diagnostics.iter().any(|diagnostic| matches!(
            &diagnostic.diagnostic.kind,
            DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name }
                if type_name == "bool" && trait_name.ends_with("Tag")
        )),
        "{diagnostics:?}"
    );
}

#[test]
fn exported_enum_arguments_have_closed_layouts() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/type_exports/enum-bound-alias.kgr"),
    );
    let checked = checked(&sources, root);
    let program =
        lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let decoded = stripped(&program, &Default::default());
    let decoded = decoded.program();
    let root = &decoded.modules[decoded.root.index()];
    let ExportTarget::Type { ty: wrapper, .. } = &root
        .exports
        .iter()
        .find(|e| e.name == "Exported")
        .unwrap()
        .target
    else {
        panic!("expected enum application")
    };
    let TyKind::Enum(wrapper) = wrapper.kind() else {
        panic!("export remains a non-object enum application")
    };
    let TyKind::Enum(option) = wrapper.arguments[0].kind() else {
        panic!("expected a concrete Option payload layout")
    };
    assert_eq!(option.arguments, [Ty::builtin(BuiltinType::I32)]);
    for application in [wrapper, option] {
        let identity = &application.declaration;
        let owner = decoded
            .modules
            .iter()
            .find(|module| &module.identity == identity.module())
            .unwrap();
        assert!(
            owner
                .layouts
                .iter()
                .any(|layout| layout.ty() == Ty::enumeration(application.clone()))
        );
    }
    assert!(
        decoded
            .functions
            .iter()
            .all(|body| body.identity.module() != &root.identity),
        "type proofs do not demand executable bodies"
    );
}

#[test]
fn exported_view_resolves_parents_before_emission() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/type_exports/projected-supertrait.kgr"),
    );
    let checked = checked(&sources, root);
    // Mirror the SDK's demand-driven platform. An eager test compilation
    // admits the entire standard library through the prelude.
    let packages = checked
        .modules()
        .iter()
        .map(|module| module.lowered.source.module_identity().package())
        .filter(|package| package.as_str() != "pkg")
        .cloned()
        .collect();
    let input = compilation(&checked).with_bundled_platform(&packages);
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let stripped = stripped(&mir, &Default::default());
    let program = stripped.program();
    let root = &program.modules[program.root.index()];
    let ExportTarget::Type { ty: view, .. } = &root
        .exports
        .iter()
        .find(|e| e.name == "View")
        .unwrap()
        .target
    else {
        panic!("expected view")
    };
    let TyKind::Trait(view) = view.kind() else {
        panic!("expected the child interface")
    };
    assert_eq!(view.declaration.name(), Some("Rows"));
    assert_eq!(view.arguments, [Ty::builtin(BuiltinType::I32)]);
    let lookup = |ty| root.interfaces.iter().find(|i| &i.interface == ty).unwrap();
    let [source] = lookup(view).parents.as_slice() else {
        panic!("Rows extends Source")
    };
    let [iterable] = lookup(source).parents.as_slice() else {
        panic!("Source extends Iterable")
    };
    assert_eq!(iterable.declaration, Protocol::Iterable.definition());
    assert!(
        iterable
            .associated_types
            .iter()
            .any(|(id, item)| id.name() == Some("Item") && item == &Ty::builtin(BuiltinType::I32))
    );
    assert!(
        program
            .functions
            .iter()
            .all(|body| body.identity.module() != &root.identity)
    );
    assert!(
        root.vtables.is_empty(),
        "a proof alone does not construct a value"
    );
}

#[test]
fn unused_closed_exports_demand_owner_layouts_and_transitive_private_fields() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "types",
        include_str!("../../../tests/fixtures/type_exports/nested-owner.kgr"),
    );
    insert(
        &mut sources,
        "facade",
        include_str!("../../../tests/fixtures/type_exports/nested-facade.kgr"),
    );
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/type_exports/nested-root.kgr"),
    );
    let checked = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    // The three closed Cell applications each require a matching Inner layout.
    let options = MirLoweringOptions {
        max_generic_instances: 6,
        ..Default::default()
    };
    let program = lower_program_with_demands(&compilation(&checked), &options, None).unwrap();
    let owner = program
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["types"]))
        .unwrap();
    let root = program
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap();
    let exports = &program.exports().namespaces[&root.identity];
    assert_eq!(exports.types["Int"], exports.types["Again"]);
    assert_eq!(exports.types["Erased"], TypeExport::OpenAlias { arity: 1 });
    assert!(exports.modules.is_empty());
    assert!(!program.exports().namespaces.contains_key(&owner.identity));
    assert_eq!(
        owner
            .structures
            .iter()
            .filter(|layout| !layout.arguments.is_empty())
            .count(),
        6,
        "two object aliases, one nested struct application and their private field layouts"
    );
    let TypeExport::Closed(wrapped) = &exports.types["Wrapped"] else {
        panic!("non-object alias retains its checked type")
    };
    let TyKind::Tuple(wrapped) = wrapped.kind() else {
        panic!("non-object alias retains its checked type")
    };
    let TypeExport::Closed(int) = &exports.types["Int"] else {
        panic!("closed alias")
    };
    let TypeExport::Closed(boolean) = &exports.types["Bool"] else {
        panic!("closed alias")
    };
    for ty in [int, boolean, &wrapped[0]] {
        let TyKind::Struct(ty) = ty.kind() else {
            panic!("closed script struct export")
        };
        let layout = owner
            .structures
            .iter()
            .find(|layout| layout.declaration == ty.declaration && layout.arguments == ty.arguments)
            .unwrap();
        let TyKind::Struct(inner) = layout.fields[0].ty.kind() else {
            panic!("transitive private field")
        };
        let inner = owner
            .structures
            .iter()
            .find(|layout| {
                layout.declaration == inner.declaration && layout.arguments == inner.arguments
            })
            .unwrap();
        assert_eq!(inner.fields[0].ty, ty.arguments[0]);
        assert_eq!(layout.arguments.len(), 1);
    }
    assert!(
        owner
            .structures
            .iter()
            .all(|layout| layout.arguments != [Ty::builtin(BuiltinType::U32)])
    );
    assert!(
        program
            .modules()
            .iter()
            .all(|module| module.functions.is_empty())
    );
    assert!(
        program
            .modules()
            .iter()
            .filter(|module| !module.identity.path_eq(&["types"]))
            .all(|module| module
                .structures
                .iter()
                .all(|layout| layout.arguments.is_empty()))
    );

    let error = lower_program_with_demands(
        &compilation(&checked),
        &MirLoweringOptions {
            max_generic_instances: options.max_generic_instances - 1,
            ..options
        },
        None,
    )
    .unwrap_err();
    assert!(matches!(error, SourceProgramError::Lowering {
        module, error: MirLoweringError::Diagnostic(diagnostic)
    } if module.path_eq(&["types"]) && matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded {
        resource: "generic instances", limit: 5
    })));
}
