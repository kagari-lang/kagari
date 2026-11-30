use super::*;
use crate::{analyze_source, typeck::table::CallTarget};
use kagari_source::source::SourceFile;

/* stdlib test support paused (NC01-NC06).
fn foundation_vec(definitions: &DefinitionTable, item: TypeId) -> TypeId {
    TypeId::NativeObject(NominalType {
        declaration: definitions
            .lookup(&library::type_id("Vec", DefinitionKind::NativeType))
            .unwrap(),
        arguments: vec![item],
        associated_types: Default::default(),
    })
} */

/* stdlib test support paused (NC01-NC06).
fn foundation_interface(definitions: &DefinitionTable, name: &str) -> NominalType {
    NominalType {
        declaration: definitions.lookup(&library::trait_id(name)).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    }
} */

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn infers_vec_method_call_types() {
    let source = SourceFile::new(
        "array-method.kgr",
        r#"
fn main() -> u64 {
    val values = Vec::from([1, 2]);
    val next = values.push(3);
    next.len()
}
"#,
    );
    let analyzed = crate::tests::analyze_with_standard(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("checked installed declarations");
    let typed = &analyzed.typed;
    let lowered = &analyzed.lowered;
    let function = &lowered.module.functions[0];
    let block = lowered.module.block(function.implementation.script_body().unwrap());

    let push_expr = match &lowered.module.stmt(block.statements[1]).kind {
        StmtKind::Binding { initializer, .. } => *initializer,
        other => panic!("unexpected stmt kind: {other:?}"),
    };
    let tail_expr = block.tail_expr.expect("tail expr");

    assert_eq!(
        typed.type_table.expr_type(push_expr),
        Some(foundation_vec(
            analyzed.declarations.definitions(),
            TypeId::Builtin(BuiltinType::I32)
        ))
    );
    assert_eq!(
        typed.type_table.expr_type(tail_expr),
        Some(TypeId::Builtin(BuiltinType::U64))
    );
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn infers_map_method_call_types() {
    let source = SourceFile::new(
        "string-method.kgr",
        r#"use std::collections::{HashMap};

fn main(value: HashMap<String, i32>) -> u64 {
    value.len()
}
"#,
    );
    let analyzed = crate::tests::analyze_with_standard(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("checked installed declarations");
    let typed = &analyzed.typed;
    let lowered = &analyzed.lowered;
    let function = &lowered.module.functions[0];
    let block = lowered.module.block(function.implementation.script_body().unwrap());
    let tail_expr = block.tail_expr.expect("tail expr");

    assert_eq!(
        typed.type_table.expr_type(tail_expr),
        Some(TypeId::Builtin(BuiltinType::U64))
    );
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn exposes_installed_standard_declarations_and_checked_signatures() {
    use crate::tests::standard::standard_modules;

    assert!(standard_surface::builtin_type("String").is_some());
    assert!(standard_surface::builtin_type("u64").is_some());
    assert!(standard_surface::builtin_type("str").is_none());
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("contracts.kgr", "fn main() {}".into(), SourceLayer::Base)
        .unwrap();
    let snapshot = test_analysis()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let authoring_facts = snapshot
        .file(root)
        .unwrap()
        .to_unverified(&Default::default())
        .unwrap();
    let facts = authoring_facts.records().facts();
    let declarations = snapshot.declaration_snapshot();
    for (kind, arity, variants) in [
        ("Option", 1, ["Some", "None"]),
        ("Result", 2, ["Ok", "Err"]),
    ] {
        let enumeration = facts
            .aggregates
            .enumerations()
            .find(|declaration| {
                snapshot
                    .definitions()
                    .resolve(declaration.id)
                    .unwrap()
                    .last()
                    .is_some_and(|part| part.name == kind)
            })
            .unwrap();
        assert_eq!(enumeration.generic_params.len(), arity);
        assert_eq!(
            enumeration
                .variants
                .iter()
                .map(|variant| variant.name.as_str())
                .collect::<Vec<_>>(),
            variants
        );
    }
    for (name, arity) in [("HashMap", 2), ("HashSet", 1)] {
        let (file, declaration) = declarations
            .files()
            .find_map(|file| {
                file.declarations()
                    .iter()
                    .find(|item| item.name == name)
                    .map(|declaration| (file, declaration))
            })
            .unwrap();
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("type declaration")
        };
        assert_eq!(file.declarations().parameters_of(id).len(), arity);
    }
    assert_eq!(
        declarations.files().count(),
        standard_modules().len() + snapshot.inputs().core_modules().len() + 1
    ); // User input plus installed library modules.
    assert!(declarations.files().any(|file| {
        standard_modules()
            .iter()
            .any(|module| file.source().module_identity() == &module.records().identity)
    }));
    assert!(surface::supports_const_type(&TypeId::Builtin(
        BuiltinType::U64
    )));
    assert!(!surface::supports_const_type(&TypeId::Builtin(
        BuiltinType::String
    )));
    assert!(surface::supports_hash_key(
        snapshot.definitions(),
        &TypeId::Builtin(BuiltinType::String)
    ));
    assert!(!surface::supports_hash_key(
        snapshot.definitions(),
        &TypeId::Builtin(BuiltinType::F64)
    ));

    let signature = |owner, binding| {
        declarations
            .files()
            .find_map(|source| {
                snapshot
                    .signature_snapshot()
                    .file(source.source().id())
                    .unwrap()
                    .signatures()
                    .facts()
                    .functions()
                    .iter()
                    .find(|function| {
                        source.declarations().definition(ResolvedName::Function(function.id))
                            == Some(&binding_id(snapshot.definitions(), owner, binding))
                            && matches!(function.implementation, FunctionImplementation::Native(_))
                    })
            })
            .expect("checked native function signature")
    };
    let map_get = signature("collections", "get");
    let key_bounds = map_get.bounds.get(&map_get.params[1].ty).unwrap();
    for kind in [Protocol::Eq, Protocol::Hash] {
        assert!(key_bounds.iter().any(|interface| interface.declaration
            == kind.nominal(snapshot.definitions()).unwrap().declaration));
    }
    assert_eq!(map_get.params.len(), 2);
    for (owner, binding) in [("collections", "insert"), ("vec", "push"), ("iter", "next")] {
        assert!(matches!(signature(owner, binding).implementation, FunctionImplementation::Native(_)));
    }
    let set = facts
        .aggregates
        .trait_(&foundation_interface(snapshot.definitions(), "Set").declaration)
        .unwrap();
    assert_eq!(
        set.methods
            .iter()
            .map(|method| method.name.as_str())
            .collect::<Vec<_>>(),
        ["len", "is_empty", "contains"]
    );
    let len = signature("vec", "len");
    assert_eq!(len.params.len(), 1);
    assert_eq!(len.params[0].name, "self");
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn resolves_language_builtin_type_annotations() {
    use crate::{analysis::AnalysisDatabase, tests::standard::standard_modules};
    use kagari_source::source_database::SourceSnapshot;

    let source = SourceFile::new(
        "native-annotations.kgr",
        r#"use std::collections::{HashMap, HashSet};
use app::aliases::Pick;

fn choose(value: Pick<i32>) -> Pick<i32> { value }
fn fallible(value: Result<i32, String>) -> Result<i32, String> { value }
fn lookup(value: HashMap<String, i32>) -> HashMap<String, i32> { value }
fn unique(value: HashSet<String>) -> HashSet<String> { value }
fn sized(value: u64) -> u64 { value }
fn constructed() -> Pick<i32> { Pick(7) }
"#,
    );
    let mut aliases = ModuleDecl::new(kagari_stdlib::namespaces::module("app", "aliases"));
    let context = DefinitionContext::new().unwrap();
    let mut modules = adoption::adopt(
        &standard_modules(),
        &context,
        &Default::default(),
    )
    .unwrap();
    let option = context.lookup(&binding::option_declaration()).unwrap();
    let some = context
        .snapshot()
        .lookup_child(option, DefinitionKind::Variant, "Some", 0)
        .unwrap();
    aliases
        .exports
        .insert(ExportName::new(NameNamespace::Type, "Pick"), option);
    aliases
        .exports
        .insert(ExportName::new(NameNamespace::Value, "Pick"), some);
    aliases.collect_definitions(&context).unwrap();
    modules.push(Arc::new(
        DefinitionMetadata::checked(context.snapshot(), aliases, &Default::default()).unwrap(),
    ));
    let root = source.id();
    let mut database = AnalysisDatabase::default();
    database.set_native_modules(modules);
    let snapshot = database
        .snapshot(SourceSnapshot::single_file(Arc::new(source)), &Default::default())
        .expect("installed declaration analysis");
    let analyzed = snapshot
        .file(root)
        .unwrap()
        .result()
        .clone()
        .into_checked()
        .expect("checked installed declarations");
    let typed = &analyzed.typed;

    assert_eq!(
        typed.signatures.functions()[0].return_type,
        TypeId::Enum(crate::types::NominalType {
            declaration: analyzed
                .declarations
                .definitions()
                .lookup(&binding::option_declaration())
                .unwrap(),
            arguments: vec![TypeId::Builtin(BuiltinType::I32)],
            associated_types: Default::default()
        })
    );
    assert_eq!(
        typed.signatures.functions()[1].return_type,
        TypeId::Enum(crate::types::NominalType {
            declaration: analyzed
                .declarations
                .definitions()
                .lookup(&binding::result_declaration())
                .unwrap(),
            arguments: vec![
                TypeId::Builtin(BuiltinType::I32),
                TypeId::Builtin(BuiltinType::String),
            ],
            associated_types: Default::default()
        })
    );
    assert_eq!(
        typed.signatures.functions()[2].return_type,
        TypeId::NativeObject(NominalType {
            declaration: analyzed
                .declarations
                .definitions()
                .lookup(&library::type_id("HashMap", DefinitionKind::NativeType))
                .unwrap(),
            arguments: vec![
                TypeId::Builtin(BuiltinType::String),
                TypeId::Builtin(BuiltinType::I32)
            ],
            associated_types: Default::default()
        })
    );
    assert_eq!(
        typed.signatures.functions()[3].return_type,
        TypeId::NativeObject(NominalType {
            declaration: analyzed
                .declarations
                .definitions()
                .lookup(&library::type_id("HashSet", DefinitionKind::NativeType))
                .unwrap(),
            arguments: vec![TypeId::Builtin(BuiltinType::String)],
            associated_types: Default::default()
        })
    );
    assert_eq!(
        typed.signatures.functions()[4].return_type,
        TypeId::Builtin(BuiltinType::U64)
    );
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn resolves_native_constructor_imports_facade_exports_and_function_calls() {
    let source = SourceFile::new(
        "constructor-imports.kgr",
        r#"
        pub use alloc::vec as foundation;
        use alloc::vec::Vec::new as make_list;
        fn alias() -> Vec<i32> { make_list() }
        fn qualified() -> Vec<i32> { foundation::Vec::new() }
    "#,
    );
    let analyzed = crate::tests::analyze_with_standard(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("checked constructor imports");
    for (name, function) in [("foundation", false), ("make_list", true)] {
        let binding = analyzed
            .names
            .items
            .lookup(
                name,
                if function {
                    NameNamespace::Value
                } else {
                    NameNamespace::Type
                },
            )
            .unwrap()
            .target()
            .unwrap();
        let (unit, is_function) = match &binding {
            ResolvedName::Source(target) => {
                assert!(matches!(target.item, SourceItem::Function(_)));
                (&target.unit, true)
            }
            ResolvedName::Namespace(NamespaceId::Module(unit)) => (unit, false),
            other => panic!("source namespace or constructor: {other:?}"),
        };
        assert_eq!(
            analyzed.names.catalog.identity(unit.module),
            &kagari_stdlib::namespaces::type_owner("Vec")
        );
        assert!(analyzed.names.catalog.valid(unit));
        assert_eq!(is_function, function);
    }
    let lowered = &analyzed.lowered;
    for function in &lowered.module.functions {
        let tail = lowered
            .module
            .block(function.implementation.script_body().unwrap())
            .tail_expr
            .unwrap();
        let call = analyzed.typed.type_table.call_resolution(tail).unwrap();
        let CallTarget::SourceFunction(target) = &call.target else {
            panic!("imported constructor");
        };
        let imported = analyzed.imported_functions.target(target).unwrap();
        assert_eq!(
            *analyzed
                .declarations
                .definitions()
                .resolve(imported.declaration)
                .unwrap()
                .module(),
            kagari_stdlib::namespaces::type_owner("Vec")
        );
        assert_eq!(imported.signature.name, "new");
        assert_eq!(call.type_arguments, [TypeId::Builtin(BuiltinType::I32)]);
        assert_eq!(
            analyzed.typed.type_table.expr_type(tail),
            Some(foundation_vec(
                analyzed.declarations.definitions(),
                TypeId::Builtin(BuiltinType::I32)
            ))
        );
    }
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn type_checks_standard_methods_and_records_checked_bindings() {
    let source = SourceFile::new(
        "standard-methods.kgr",
        r#"use std::collections::{HashMap};

fn get(values: HashMap<String, i32>) -> Option<i32> {
    values.get("key")
}

fn len(value: Vec<i32>) -> u64 {
    value.len()
}

fn popped(values: Vec<i32>) -> Option<i32> {
    values.pop()
}
"#,
    );
    let analyzed = crate::tests::analyze_with_standard(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("checked installed method declarations");
    let lowered = &analyzed.lowered;
    let typed = &analyzed.typed;
    let binding = |expression| {
        let call = typed.type_table.call_resolution(expression).unwrap();
        let CallTarget::TraitMethod { method, interface } = &call.target else {
            panic!("checked trait method target: {:?}", call.target);
        };
        (
            interface.declaration,
            analyzed
                .declarations
                .definitions()
                .resolve(*method)
                .unwrap()
                .last()
                .unwrap()
                .name
                .to_owned(),
        )
    };

    let keys_tail = lowered
        .module
        .block(lowered.module.functions[0].implementation.script_body().unwrap())
        .tail_expr
        .expect("keys tail expr");
    assert_eq!(
        binding(keys_tail),
        (
            analyzed
                .declarations
                .definitions()
                .lookup(&library::trait_id("Map"))
                .unwrap(),
            "get".into()
        )
    );
    assert_eq!(
        typed.type_table.expr_type(keys_tail),
        Some(TypeId::Enum(crate::types::NominalType {
            declaration: analyzed
                .declarations
                .definitions()
                .lookup(&binding::option_declaration())
                .unwrap(),
            arguments: vec![TypeId::Builtin(BuiltinType::I32)],
            associated_types: Default::default()
        }))
    );

    let chars_tail = lowered
        .module
        .block(lowered.module.functions[1].implementation.script_body().unwrap())
        .tail_expr
        .expect("chars tail expr");
    assert_eq!(
        binding(chars_tail),
        (
            analyzed
                .declarations
                .definitions()
                .lookup(&library::trait_id("List"))
                .unwrap(),
            "len".into()
        )
    );

    let popped_tail = lowered
        .module
        .block(lowered.module.functions[2].implementation.script_body().unwrap())
        .tail_expr
        .expect("popped tail expr");
    assert_eq!(
        typed.type_table.expr_type(popped_tail),
        Some(TypeId::Enum(crate::types::NominalType {
            declaration: analyzed
                .declarations
                .definitions()
                .lookup(&binding::option_declaration())
                .unwrap(),
            arguments: vec![TypeId::Builtin(BuiltinType::I32)],
            associated_types: Default::default()
        }))
    );
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn enforces_standard_hash_key_constraints_for_collections_and_generic_calls() {
    let source = SourceFile::new(
        "test.kg",
        r#"use std::collections::{HashMap, HashSet};
use std::hash::{Hash};

fn contains<K: Eq + Hash, V>(values: HashMap<K, V>, key: K) -> bool {
    values.contains_key(key)
}

fn unique<T: Eq + Hash>(values: HashSet<T>) -> u64 {
    values.len()
}
"#,
    );
    crate::tests::analyze_with_standard(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("hash-key constrained generics should type check");

    let source = SourceFile::new(
        "test.kg",
        "use std::collections::{HashMap};\nfn bad(values: HashMap<f64, i32>) -> u64 { values.len() }",
    );
    let diagnostics = crate::tests::analyze_with_standard(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect_err("f64 map keys should reject");
    assert!(diagnostics.iter().any(|diagnostic| {
        matches!(
            &diagnostic.kind,
            DiagnosticKind::StandardConstraintNotSatisfied { type_name, constraint, .. }
                if type_name == "f64" && constraint == "Eq + Hash"
        )
    }));

    let source = SourceFile::new(
        "test.kg",
        "use std::collections::{HashMap};\nfn bad<K, V>(values: HashMap<K, V>) -> u64 { values.len() }",
    );
    let diagnostics = crate::tests::analyze_with_standard(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect_err("unconstrained generic map key should reject");
    assert!(diagnostics.iter().any(|diagnostic| {
        matches!(
            &diagnostic.kind,
            DiagnosticKind::StandardConstraintNotSatisfied { type_name, constraint, .. }
                if type_name == "K" && constraint == "Eq + Hash"
        )
    }));

    // Header checking must defer nominal proofs, then reject missing evidence
    // even when no function body constructs or accesses the declaration.
    for declaration in [
        "struct Store { val keys: HashSet<Key> }",
        "enum Store { Keys(HashSet<Key>) }",
    ] {
        let source = SourceFile::new(
            "test.kg",
            format!("use std::collections::HashSet; struct Key {{}} {declaration}"),
        );
        let diagnostics = crate::tests::analyze_with_standard(&source)
            .expect("installed declaration analysis")
            .into_checked()
            .expect_err("nominal keys still require explicit protocols");
        assert!(diagnostics.iter().any(|diagnostic| matches!(
            &diagnostic.kind,
            DiagnosticKind::StandardConstraintNotSatisfied { type_name, constraint, .. }
                if type_name == "Key" && constraint == "Eq + Hash"
        )));
    }
}
*/

#[test]
fn checks_standard_numeric_surface() {
    let source = SourceFile::new(
        "test.kg",
        r#"
fn signed(value: i16) -> i16 { -value }
fn unsigned(lhs: u64, rhs: u64) -> u64 { lhs + rhs }
fn float(lhs: f64, rhs: f64) -> bool { lhs < rhs }
"#,
    );
    analyze_source(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("standard numeric types should check");

    let source = SourceFile::new("test.kg", "fn bad(value: u32) -> u32 { -value }");
    let diagnostics = analyze_source(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect_err("unsigned negation should reject");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind
            == DiagnosticKind::UnaryOperandTypeMismatch {
                operator: "-",
                expected: "numeric".to_string(),
                found: "u32".to_string(),
            }
    }));
}

#[test]
fn print_requires_a_declaration_and_resolves_to_a_script_function() {
    let missing = SourceFile::new(
        "implicit-print.kgr",
        include_str!("../../../tests/fixtures/typeck/implicit-print.kgr"),
    );
    let diagnostics = analyze_source(&missing)
        .unwrap()
        .into_checked()
        .expect_err("print is not supplied by the prelude");
    assert!(diagnostics.iter().any(|diagnostic| {
        matches!(&diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "print")
    }));

    let defined = SourceFile::new(
        "user-print.kgr",
        include_str!("../../../tests/fixtures/typeck/user-print.kgr"),
    );
    let analyzed = analyze_source(&defined)
        .unwrap()
        .into_checked()
        .expect("user-defined print should use its own signature");
    let module = &analyzed.lowered.module;
    let print = module.functions.iter().find(|f| f.name == "print").unwrap();
    let (call, _) = module
        .nodes
        .expressions()
        .find(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
        .unwrap();
    assert_eq!(
        analyzed
            .typed
            .type_table()
            .call_resolution(call)
            .unwrap()
            .target,
        CallTarget::Function(print.id),
    );
}

/* stdlib test support paused (NC01-NC06).
fn binding_id(definitions: &DefinitionTable, owner: &str, name: &str) -> DefinitionId {
    use crate::tests::standard::standard_modules;

    for module in standard_modules()
        .into_iter()
        .filter(|module| module.records().identity.path == [owner])
    {
        for declaration in module
            .records()
            .native_declarations(module.definitions())
            .unwrap()
        {
            let CallableImplementation::Native(id) = declaration.function.implementation else {
                continue;
            };
            let view = module.definitions().resolve(id).unwrap();
            if view.last().is_some_and(|part| part.name == name) {
                return definitions
                    .lookup(&view.to_path())
                    .expect("adopted native binding");
            }
        }
    }
    panic!("installed native binding {name}")
} */
