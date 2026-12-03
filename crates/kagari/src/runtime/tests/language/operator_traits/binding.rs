use crate::runtime::tests::language::library_namespaces::standard_engine;

use kagari_bytecode::instruction::{BinaryOp, BytecodeInstruction, CallTarget};
use kagari_common::identity::DefinitionKind;
use kagari_hir::compile_input::provider::project_provider_modules;
use kagari_source::source::SourceFile;
use kagari_stdlib::{identity as library, namespaces};
use kagari_types::{callable::CallableImplementation, scalar::BuiltinType, ty::Ty};

#[test]
fn arithmetic_stays_direct_and_indexing_uses_its_checked_native_binding() {
    let engine = standard_engine(Default::default());
    let analysis = engine.analyze_source(
        SourceFile::new(
            "direct-and-native-index.kgr",
            include_str!(
                "../../../../../tests/fixtures/language/operator_traits/direct-and-native-index.kgr"
            ),
        ),
        &Default::default(),
    ).unwrap();
    let checked = analysis.check(&Default::default()).unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let module = &artifact.records().program.modules[artifact.records().program.root.index()];
    let main = module
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    assert!(
        main.instructions.iter().any(|instruction| matches!(
            instruction,
            BytecodeInstruction::ReadAggregateIndex { .. }
        ))
    );
    assert!(
        main.instructions
            .iter()
            .all(|instruction| !matches!(instruction, BytecodeInstruction::Call { .. }))
    );
    for expected in [BinaryOp::Add, BinaryOp::Sub] {
        assert!(
            main.instructions
                .iter()
                .any(|instruction| match instruction {
                    BytecodeInstruction::Binary { op, .. }
                    | BytecodeInstruction::BinaryOperands { op, .. } => *op == expected,
                    _ => false,
                }),
            "missing direct {expected:?}"
        );
    }

    let explicit = module
        .functions
        .iter()
        .find(|function| function.name == "explicit_index")
        .unwrap();
    let calls = explicit
        .instructions
        .iter()
        .filter_map(|instruction| match instruction {
            BytecodeInstruction::Call { callee, .. } => Some(callee),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 1);
    let CallTarget::Native(index) = calls[0] else {
        panic!("native Index binding")
    };
    let snapshot = analysis.snapshot().signature_snapshot();
    let file = snapshot
        .declaration_snapshot()
        .files()
        .find(|file| {
            *file.source().module_identity() == namespaces::module("core", "array").unwrap()
        })
        .unwrap()
        .source()
        .id();
    let providers = project_provider_modules(snapshot, [file], &Default::default()).unwrap();
    let provider = &providers[0];
    let definitions = provider.definitions;
    let implementations = provider
        .implementations
        .iter()
        .map(|(_, implementation)| implementation)
        .filter(|implementation| {
            let [parameter] = implementation.generic_params.as_slice() else {
                return false;
            };
            let Some(interface) = &implementation.trait_type else {
                return false;
            };
            implementation.for_type == Ty::Array(Box::new(parameter.as_type()))
                && definitions
                    .resolve(interface.declaration)
                    .unwrap()
                    .to_name()
                    == library::trait_id("Index")
                && interface.arguments == [Ty::Builtin(BuiltinType::U64)]
        })
        .collect::<Vec<_>>();
    assert_eq!(
        implementations.len(),
        1,
        "unique [T] as core::ops::Index<u64> implementation"
    );
    let implementation = implementations[0];
    let interface = implementation.trait_type.as_ref().unwrap();
    let output = definitions
        .lookup_child(
            interface.declaration,
            DefinitionKind::AssociatedType,
            "Output",
            0,
        )
        .unwrap();
    let item = implementation.generic_params[0].as_type();
    assert_eq!(interface.associated_types.len(), 1);
    assert_eq!(interface.associated_types[&output], item);
    let methods = implementation
        .methods
        .iter()
        .filter(|method| method.name == "index")
        .collect::<Vec<_>>();
    assert_eq!(methods.len(), 1);
    assert_eq!(methods[0].return_type, item);
    let CallableImplementation::Native(binding) = methods[0].implementation else {
        panic!("native array Index binding")
    };
    let expected = definitions.resolve(binding).unwrap().to_name();
    assert_eq!(
        expected.module(),
        &namespaces::module("core", "array").unwrap()
    );
    assert_eq!(
        artifact
            .definitions()
            .resolve(module.native_imports[index.index()].binding)
            .unwrap()
            .to_name(),
        expected,
    );
}
