use crate::runtime::tests::language::float_methods::{FLOATS, Float, engine};
use kagari_core_source::add_foundation;
use kagari_sema::{analysis::AnalysisDatabase, program::ProgramCheckError};
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_std_source::LIBRARY;
use rstest::rstest;
use std::sync::Arc;

#[test]
fn float_math_requires_lexical_scope_for_concrete_receivers() {
    let cancel = Default::default();
    let mut db = AnalysisDatabase::default();
    let prelude = LIBRARY.offered_preludes().next().unwrap().unwrap();
    let aliases = LIBRARY.aliases();
    // The unrelated std import activates the package. The qualified bound
    // makes powi available to T, not sin available on the concrete f32.
    let body = include_str!(
        "../../../../../../tests/fixtures/language/numeric_methods/float_math_visibility.kgr"
    );
    for (import, use_prelude, visible) in [
        ("", false, false),
        ("use std::math::FloatMath;\n", false, true),
        ("use std::math::FloatMath as _;\n", false, true),
        ("", true, true),
    ] {
        let app = Arc::new(SourceFile::new("float-math.kgr", format!("{import}{body}")));
        let package = app.module_identity().package();
        let mut assembly = SourceSnapshot::single_file(app.clone()).assembly();
        add_foundation(&mut assembly);
        assembly
            .add_files(LIBRARY.documents().unwrap())
            .add_aliases([package], &aliases);
        if use_prelude {
            assembly.add_prelude([package], &prelude);
        }
        let snapshot = db
            .snapshot(assembly.finish(&cancel).unwrap(), &cancel)
            .unwrap();
        let result = snapshot.check_program(app.id(), &cancel);
        if visible {
            result
                .unwrap_or_else(|error| panic!("{import:?}, use_prelude={use_prelude}: {error:?}"));
        } else {
            let Err(ProgramCheckError::Diagnostics(diagnostics)) = result else {
                panic!("expected a missing method, got {result:?}");
            };
            assert!(
                matches!(diagnostics.as_slice(), [only] if only.file == app.id()
                && matches!(&only.diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "sin")),
                "{diagnostics:?}"
            );
        }
    }
}

#[rstest]
#[case::f32(FLOATS[0])]
#[case::f64(FLOATS[1])]
fn math_signatures_reject_wrong_arity_exponent_types_and_result_widths(#[case] float: Float) {
    let compiler = engine();
    let mut invalid = Vec::new();
    let ty = float.ty;
    let other = if ty == "f32" { "f64" } else { "f32" };
    let value = format!("1.0{ty}");
    for method in ["sin", "cos", "tan", "asin", "acos", "atan", "exp", "ln"] {
        invalid.push(format!("val result = ({value}).{method}({value});"));
        invalid.push(format!("val result = {ty}::{method}();"));
        invalid.push(format!("val result: {other} = ({value}).{method}();"));
    }
    for (method, argument) in [
        ("atan2", value.clone()),
        ("powf", value.clone()),
        ("powi", "1i32".into()),
    ] {
        invalid.push(format!("val result = ({value}).{method}();"));
        invalid.push(format!(
            "val result = ({value}).{method}({argument}, {argument});"
        ));
        invalid.push(format!(
            "val result: {other} = ({value}).{method}({argument});"
        ));
        invalid.push(format!("val result = {ty}::{method}({argument});"));
    }
    for method in ["atan2", "powf"] {
        for wrong in [format!("1.0{other}"), "1i32".into(), "true".into()] {
            invalid.push(format!("val result = ({value}).{method}({wrong});"));
        }
    }
    // powi's i32 exponent is independent of receiver width. In particular,
    // accepting a numeric cast here would incorrectly admit float or u32.
    for wrong in ["1.0f32", "1.0f64", "1u32", "1i64", "1u64", "true"] {
        invalid.push(format!("val result = ({value}).powi({wrong});"));
    }
    for statement in invalid {
        assert!(
            compiler
                .compile_to_artifact(
                    SourceFile::new(
                        "invalid-float-math.kgr",
                        format!("use std::math::FloatMath;\nfn main() {{ {statement} }}")
                    ),
                    Default::default(),
                )
                .is_err(),
            "unexpectedly accepted {statement}"
        );
    }
}
