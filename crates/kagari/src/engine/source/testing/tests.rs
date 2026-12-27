use super::*;
use crate::engine::{
    packages::PackageBuildSet,
    source::{driver::incremental::QueryInputs, watch::PatchCompiler},
};
use kagari_compiler::source::{
    lower::MirLoweringError,
    program::{SourceProgramError, prepare_program},
};
use kagari_package::{
    modules::VirtualSources,
    project::{ProjectInputs, ProjectOptions},
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/sdk/tests/src/lib.kgr");

fn project(text: &str, test: bool) -> ProjectInputs {
    let cancel = CancellationToken::default();
    let source = VirtualSources::new(
        [
            (
                "Kagari.toml".into(),
                include_str!("../../../../tests/fixtures/sdk/tests/Kagari.toml").into(),
            ),
            ("src/lib.kgr".into(), text.into()),
        ],
        &cancel,
    )
    .unwrap()
    .with_source_id("suite")
    .unwrap();
    ProjectInputs::load(
        &source,
        "",
        &ProjectOptions {
            test,
            ..Default::default()
        },
        &cancel,
    )
    .unwrap()
}

fn checked(text: &str) -> CompileResult<CheckedTests> {
    let project = project(text, true);
    check(
        &Engine::builder().build().unwrap(),
        project.programs().values().next().unwrap(),
        NonZeroUsize::MIN,
        vec![],
        &CancellationToken::default(),
    )
}

#[test]
fn lists_declarations_once_in_module_order_with_physical_names() {
    let checked = checked(SOURCE).unwrap();
    let names: Vec<_> = checked
        .cases()
        .iter()
        .map(|case| {
            let span = case.span();
            assert_eq!(
                &SOURCE[span.start..span.end],
                case.name().rsplit("::").next().unwrap()
            );
            assert!(
                case.source_name().ends_with("src/lib.kgr"),
                "{}",
                case.source_name()
            );
            case.name()
        })
        .collect();
    assert_eq!(
        names,
        [
            "suite::top",
            "suite::alpha::main",
            "suite::alpha::same",
            "suite::zeta::same"
        ]
    );
}

#[test]
fn admission_rejects_a_foreign_inventory_even_with_identical_names() {
    let owner = checked(SOURCE).unwrap();
    let foreign = checked(SOURCE).unwrap();
    let jobs = NonZeroUsize::MIN;
    let options = ArtifactOptions::default().lowering;
    let admitted = owner
        .engine
        .0
        .providers
        .admit(owner.inventory.program(), jobs, &options.cancel)
        .unwrap();
    for error in [
        prepare_program(&admitted, &options, jobs).err(),
        prepare_test_program(&admitted, &foreign.inventory, &options, jobs).err(),
    ] {
        assert!(matches!(error, Some(SourceProgramError::Lowering {
            error: MirLoweringError::MissingBinding(reason), ..
        }) if reason.contains("test inventory")));
    }
}

#[test]
fn rejects_invalid_cases_before_filtering() {
    for (item, reason) in [
        ("fn main() {}", "entry"),
        ("native fn work();", "Script body"),
        ("async fn work() {}", "synchronous"),
        ("fn work<T>() {}", "generic"),
        ("fn work(x: i32) {}", "parameters"),
        ("fn work() -> i32 { 0 }", "unit"),
    ] {
        let error = checked(&format!("#[test] fn other() {{}} #[test] {item}"))
            .err()
            .unwrap();
        let records = error.diagnostics().unwrap().records();
        assert!(
            records
                .iter()
                .any(|r| r.code == "E0064" && r.message.contains(reason)),
            "{item}: {records:?}"
        );
    }
}

#[test]
fn ordinary_products_reject_test_inputs_before_cache_access() {
    let project = project(SOURCE, true);
    let inputs = project.programs().values().next().unwrap();
    let cancel = CancellationToken::default();
    let engine = Engine::builder().build().unwrap();
    let session = engine.source_session(Some("/")).unwrap();
    session.set_max_semantic_diagnostics(1);
    let test = analyze_for_tools(&session, inputs, NonZeroUsize::MIN, vec![], &cancel).unwrap();
    assert_eq!(test.snapshot().inputs().max_semantic_diagnostics(), 1);
    test.check(&cancel).unwrap();
    let driver = Driver::default();
    let queries = QueryInputs {
        toolchain: [0; 32],
        previous: vec![vec![1]].into(),
        suppliers: Default::default(),
    };
    for result in [
        PackageBuildSet::capture(&session, &project, &cancel).map(drop),
        driver.compile_package(&session, inputs, &cancel).map(drop),
        driver
            .check_package(&session, inputs, None, &cancel)
            .map(drop),
        driver
            .build_package(&session, inputs, Default::default(), Some(queries))
            .map(drop),
        PatchCompiler::start(&session, inputs, Default::default(), NonZeroUsize::MIN).map(drop),
    ] {
        assert!(
            matches!(result, Err(EmbeddingError::Source { message }) if message.contains("test root"))
        );
    }
}
