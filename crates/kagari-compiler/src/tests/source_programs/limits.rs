//! Program-wide lowering limits and their source attribution.

use super::{fixture, insert};
use crate::{
    source::{
        lower::{MirLoweringError, instances::MirLoweringOptions},
        program::{SourceProgramError, lower_program_with_demands},
    },
    tests::common::{bare_compilation, compilation},
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::SemanticDb;
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};

#[test]
fn program_limits_are_shared_across_modules() {
    let checked = fixture();
    let ir = lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let count = ir
        .modules()
        .iter()
        .flat_map(|m| &m.functions)
        .flat_map(|f| &f.blocks)
        .map(|b| b.instructions.len() + usize::from(b.terminator.is_some()))
        .sum::<usize>();
    let error = lower_program_with_demands(
        &compilation(&checked),
        &MirLoweringOptions {
            max_instructions: count - 1,
            ..Default::default()
        },
        None,
    )
    .unwrap_err();
    assert!(
        matches!(error, SourceProgramError::Lowering { error: MirLoweringError::Diagnostic(d), .. } if matches!(d.kind, DiagnosticKind::CompileLimitExceeded {resource: "generated instructions", ..}))
    );
}

#[test]
fn inherited_body_limit_reports_the_trait_source() {
    let mut db = SourceDatabase::default();
    let model = include_str!("../../../tests/fixtures/source_package/inherited-limit-provider.kgr");
    insert(&mut db, "model", model);
    let root = insert(
        &mut db,
        "root",
        include_str!("../../../tests/fixtures/source_package/inherited-limit-user.kgr"),
    );
    let cancel = CancellationToken::default();
    let checked = SemanticDb::default()
        .snapshot(db.snapshot(), &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let limit = MirLoweringOptions {
        max_instructions: 0,
        ..Default::default()
    };
    let error = lower_program_with_demands(&bare_compilation(&checked), &limit, None).unwrap_err();
    let SourceProgramError::Lowering {
        module,
        error: MirLoweringError::Diagnostic(diagnostic),
    } = error
    else {
        panic!("expected a limit in the inherited body, got {error:?}");
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "generated instructions",
            limit: 0,
        }
    );
    assert!(module.path_eq(&["model"]));
    let span = diagnostic.span.unwrap();
    assert_eq!(&model[span.start..span.end], "42");
}
