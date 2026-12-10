use super::{DeclarationBudget, SourceDeclarations};
use crate::tests::common::lower_ok;
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};

#[test]
fn declaration_budget_counts_roots_and_authored_members_before_publication() {
    let lowered = lower_ok("fn f() {} fn g() {}");
    let cancel = CancellationToken::default();
    let mut budget = DeclarationBudget(2);
    assert!(matches!(
        SourceDeclarations::collect(&lowered, &mut budget, &cancel),
        Err(DefinitionReferenceError::LimitExceeded)
    ));
    let mut budget = DeclarationBudget(3);
    assert!(SourceDeclarations::collect(&lowered, &mut budget, &cancel).is_ok());
    assert_eq!(budget.0, 0);
}
