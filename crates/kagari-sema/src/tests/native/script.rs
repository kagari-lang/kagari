//! Complete embedded definitions are source-owned, not reconstructed default stubs.

use crate::{resolver::resolve_names, tests::common::check_module};
use kagari_hir::{
    hir::{expr::ExprKind, item::function::FunctionImplementation},
    lower::lower_module,
};
use kagari_source::source::SourceFile;

#[test]
fn embedded_script_definitions_keep_bodies_fields_and_native_binding_separate() {
    let source = SourceFile::new(
        "embedded.kgr",
        include_str!("../../../tests/fixtures/native/embedded-script.kgr"),
    );
    let lowered = lower_module(&source);
    assert_eq!(lowered.module.headers.structs[0].fields.len(), 1);
    assert!(lowered.module.headers.traits[0].methods[0].has_default);
    let get = lowered.module.headers.traits[0].methods[0].function;
    let body = lowered.module.function_body(get).unwrap();
    assert!(matches!(
        lowered
            .module
            .expr(lowered.module.block(body).tail_expr().unwrap())
            .kind,
        ExprKind::Literal(_)
    ));
    let read = lowered
        .module
        .headers
        .functions
        .iter()
        .find(|function| function.name == "read")
        .unwrap();
    let body = lowered.module.function_body(read.id).unwrap();
    assert!(matches!(
        lowered
            .module
            .expr(lowered.module.block(body).tail_expr().unwrap())
            .kind,
        ExprKind::Binary { .. }
    ));
    let method = lowered.module.headers.impls[0].methods[0].function;
    let body = lowered.module.function_body(method).unwrap();
    assert!(matches!(
        lowered
            .module
            .expr(lowered.module.block(body).tail_expr().unwrap())
            .kind,
        ExprKind::Field { .. }
    ));
    let natives = lowered
        .module
        .headers
        .functions
        .iter()
        .filter(|function| matches!(function.implementation, FunctionImplementation::Native))
        .collect::<Vec<_>>();
    assert_eq!(natives.len(), 1);
    assert_eq!(natives[0].name, "native_echo");
    let names = resolve_names(&lowered).unwrap().into_checked().unwrap();
    let checked = check_module(&lowered, &names);
    assert!(
        checked.diagnostics().is_empty(),
        "{:?}",
        checked.diagnostics()
    );
}
