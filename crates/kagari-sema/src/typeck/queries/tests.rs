use super::*;
use crate::typeck::table::persistent;
use crate::{analyze_source, typeck::TopLevelTypeIndex};
use kagari_base::identity::DefinitionKind;
use kagari_source::source::SourceFile;
use kagari_types::ty::NominalTy;
use postcard::take_from_bytes;

fn with_inputs<T>(source: &str, inspect: impl FnOnce(TypeIndexes<'_>) -> T) -> T {
    let source = SourceFile::new("game.kgr", source);
    let module = analyze_source(&source).unwrap().into_checked().unwrap();
    let cancel = CancellationToken::default();
    let catalog = module.aggregates.scope(&cancel).unwrap();
    inspect(TypeIndexes {
        aggregates: &catalog,
        declarations: &module.declarations,
        signatures: &module.typed.signatures,
        const_values: Some(&module.typed.const_values),
        top_level_index: &TopLevelTypeIndex {
            consts: module.typed.consts.clone(),
            ..Default::default()
        },
        imported_functions: &module.imported_functions,
        cancel: &cancel,
    })
}

#[test]
fn ordered_reads_recheck_absence_typed_answers_and_complete_candidate_buckets() {
    let original =
        include_str!("../../../tests/fixtures/analysis/incremental/executable_recovery.kgr");
    let bytes = with_inputs(original, |inputs| {
        let answers = ModuleAnswers::new(inputs);
        let recorder = answers.recorder();
        let query = BorrowedSema {
            inputs,
            recorder: Some(&recorder),
        };
        let owner = inputs.aggregates.structures().next().unwrap().id.clone();
        let name = |kind, name| {
            DefinitionId::root(owner.module().clone())
                .unwrap()
                .child(kind, name, 0)
                .unwrap()
        };
        let edit = name(DefinitionKind::Function, "edit");
        let missing = name(DefinitionKind::Const, "LIMIT");
        let base = name(DefinitionKind::Const, "BASE");
        assert!(query.const_value(&missing).is_none());
        assert!(query.const_value(&base).is_some());
        assert!(query.fn_signature(&edit).is_some());
        let entry = Ty::structure(NominalTy {
            declaration: owner,
            arguments: Vec::new(),
            associated_types: Default::default(),
        });
        // A short-circuiting caller still depends on every other candidate.
        let first = query
            .inherent_methods(&entry, inputs.cancel)
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(first.function.name, "count");
        let reads = recorder.finish().unwrap();
        assert!(matches!(
            reads.entries.first(),
            Some((Query::Definition(Kind::Constant, _), Answer::Absent))
        ));
        assert!(matches!(
            reads.entries.last(),
            Some((Query::Methods(_), Answer::Present(_)))
        ));
        persistent::encode_part(&reads, 0).unwrap()
    });
    let (reads, tail) = take_from_bytes::<Reads>(&bytes).unwrap();
    assert!(tail.is_empty());
    let valid = |source: &str| {
        with_inputs(source, |inputs| {
            reads.validate(&ModuleAnswers::new(inputs)).unwrap()
        })
    };
    assert!(valid(&format!(
        "fn unrelated() {{}} {}",
        original.replace("BASE + TOTAL", "3")
    )));
    assert!(!valid(&format!("{original} const LIMIT: i32 = 1;")));
    assert!(!valid(&original.replace("BASE: i32 = 1", "BASE: i32 = 3")));
    assert!(!valid(&original.replace("items: Item", "items: i64")));
    assert!(!valid(&format!(
        "{original} impl Entry {{ fn reset(self) {{}} }}"
    )));
    with_inputs(original, |inputs| {
        inputs.cancel.cancel();
        assert_eq!(reads.validate(&ModuleAnswers::new(inputs)), Err(Cancelled));
    });
}
