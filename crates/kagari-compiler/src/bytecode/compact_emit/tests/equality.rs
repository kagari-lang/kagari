use super::source::function_index;
use crate::{
    bytecode::compact_emit::emit_with_level,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::compact::{
    verify::VerifiedCompactProgram,
    wire,
    word::{
        Opcode, Operands,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_core_source::include_foundation;
use kagari_exec::ids::FunctionRef;
use kagari_mir::passes::OptLevel;
use kagari_runtime::native::bundled::CompactProviders;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::scalar::BuiltinType;
use std::sync::Arc;

#[test]
fn ordinary_structural_equality_roundtrips_compact() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(
        "compact-equality.kgr",
        include_str!("../../../../tests/fixtures/compact-equality.kgr"),
    ));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), &cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some("cmp" | "option" | "ops" | "default")
                        ))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            &cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = CheckedCompilation::from_exact_provider_evidence(&checked, [], &cancel).unwrap();
    let mut options = MirLoweringOptions::default();

    for level in [OptLevel::None, OptLevel::Release] {
        options.optimization.level = level;
        let mir = lower_program_with_demands(&input, &options, None).unwrap();
        let product = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&product, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let function = |name| FunctionRef::new(function_index(&verified.program().functions, name));
        let option = verified.instructions(function("option_diff")).unwrap();
        assert!(option.iter().any(|op| op.opcode == Opcode::TestEnumVariant));
        assert!(
            option
                .iter()
                .any(|op| op.opcode == Opcode::GetEnumPayloadScalar)
        );
        assert!(option.iter().any(|op| matches!(
            op.operands,
            Operands::Numeric {
                op: NumericOp::Binary {
                    op: NumericBinaryOp::Eq,
                    input: BuiltinType::I8,
                    rhs: BuiltinType::I8,
                },
                ..
            }
        )));

        let composite = verified.instructions(function("composite_eq")).unwrap();
        let [target] = composite
            .iter()
            .filter_map(|op| match op.operands {
                Operands::CallDirect { target, .. } => Some(FunctionRef::new(target as usize)),
                _ => None,
            })
            .collect::<Vec<_>>()[..]
        else {
            panic!("structural comparison must only call the custom member method");
        };
        let identity = &verified.function(target).unwrap().identity;
        assert_eq!(identity.declaration.kind(), Some(DefinitionKind::Method));
        assert_eq!(identity.declaration.name(), Some("eq"));
        assert!(identity.generated.is_none());

        CompactProviders::default()
            .run_units([(verified, "check")], &cancel)
            .unwrap();
    }
}
