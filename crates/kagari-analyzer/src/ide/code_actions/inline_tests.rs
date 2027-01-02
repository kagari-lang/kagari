use super::{
    EditPlan, EditTarget, extract, inline,
    local::{Semantics, Step},
    local_tests::{apply_edits, checked, project, select},
};
use crate::AnalyzerQueries;
use kagari_base::span::Span;
use kagari_hir::hir::expr::{ExprKind, ops::PrefixOp};
use kagari_sema::db::ProjectView;
use kagari_source::identity::FileId;
use kagari_types::{language::Protocol, scalar::BuiltinType};

const PRODUCT: &str = include_str!("../../../tests/fixtures/lsp/extract-product.kgr");
const SIMPLE: &str = include_str!("../../../tests/fixtures/lsp/inline-simple.kgr");
const UNSAFE: &str = include_str!("../../../tests/fixtures/lsp/inline-unsafe.kgr");

fn plan(view: &ProjectView, file: FileId, span: Span) -> Option<EditPlan> {
    inline(view, view.source(file).unwrap(), span, &Default::default()).unwrap()
}

fn apply(text: &str, action: &EditPlan) -> String {
    assert_eq!(action.title, "Inline variable");
    assert!(matches!(action.target, Some(EditTarget::Local(_))));
    apply_edits(text, action)
}

#[test]
fn cost_round_trips_from_both_names_with_carets_and_exact_ranges() {
    let text = PRODUCT.replace('\n', "\r\n");
    let (view, file) = project(&text);
    let action = extract(
        &view,
        view.source(file).unwrap(),
        select(&text, "price * count"),
        &Default::default(),
    )
    .unwrap()
    .unwrap();
    let extracted = apply_edits(&text, &action);
    let (view, file) = project(&extracted);
    let declaration = select(&extracted, "extracted");
    let start = extracted.rfind("extracted").unwrap();
    let read = Span::new(start, start + "extracted".len());
    for span in [
        declaration,
        read,
        Span::new(declaration.start + 2, declaration.start + 2),
        Span::new(read.end, read.end),
    ] {
        let action = plan(&view, file, span).unwrap();
        assert_eq!(apply(&extracted, &action), text);
        let Some(EditTarget::Local(proof)) = action.target else {
            panic!()
        };
        assert_eq!(proof.binding.unwrap().1, read.start..read.end);
    }
    assert!(view.module(file).unwrap().checked_analysis().is_none());
    for span in [
        Span::new(read.start + 1, read.end),
        Span::new(declaration.start - 1, declaration.end),
        select(&extracted, "price * count"),
        select(&extracted, "return"),
    ] {
        assert_eq!(plan(&view, file, span), None);
    }
}

#[test]
fn precedence_shadowed_uses_and_joined_block_keep_their_original_roles() {
    let (view, file) = checked(SIMPLE);
    let mut fixed = SIMPLE.to_owned();
    for (site, before, after) in [
        (
            "x + n",
            "val x = n * n;\n    val y = (x + n);",
            "val y = (n * n + n);",
        ),
        ("x = -n", "val x = -n;\n    x", "(-n)"),
        (
            "sum *",
            "val sum = a + b;\n    sum * 2i32",
            "(a + b) * 2i32",
        ),
    ] {
        let offset = SIMPLE.find(site).unwrap();
        let action =
            plan(&view, file, Span::new(offset, offset)).unwrap_or_else(|| panic!("{site}"));
        let next = apply(&fixed, &action);
        assert_eq!(next, fixed.replace(before, after));
        fixed = next;
    }
    let (updated, file) = checked(&fixed);
    let target = updated
        .queries()
        .definition_at(file, fixed.find("n * n").unwrap(), &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(target.origin.range.start, fixed.rfind("n: i32").unwrap());
    // At -2147483647 subtraction from the preceding 1 would overflow. Check
    // the actual lowered tail, not just the absence of diagnostics.
    let hir = &updated.module(file).unwrap().lowered().module;
    let function = hir
        .headers
        .functions
        .iter()
        .find(|f| f.name == "distinct")
        .unwrap();
    let block = hir.block(hir.function_body(function.id).unwrap());
    assert_eq!(block.statements().len(), 1);
    assert!(matches!(
        hir.expr(block.tail_expr().unwrap()).kind,
        ExprKind::Prefix {
            op: PrefixOp::Neg,
            ..
        }
    ));
}

#[test]
fn direct_negation_restores_the_shadowed_parameter_at_a_compact_join() {
    let text = SIMPLE
        .replace("use core::ops::{Add, Mul, Neg};", "")
        .replace("}\n    val x = -n;\n    x", "}val n=-n;n");
    let (view, file) = checked(&text);
    let at = text.find("n=-n").unwrap();
    let action = plan(&view, file, Span::new(at, at + 1)).unwrap();
    let Some(EditTarget::Local(proof)) = &action.target else {
        panic!()
    };
    let Semantics::Scalar {
        expression,
        destination,
    } = &proof.semantics
    else {
        panic!()
    };
    assert!(matches!(&destination[..], [Step::Hole(BuiltinType::I32)]));
    assert!(matches!(
        &expression[..],
        [
            Step::Direct(_, Protocol::Neg, BuiltinType::I32),
            Step::Parameter(..)
        ]
    ));
    let fixed = apply(&text, &action);
    assert_eq!(fixed, text.replace("}val n=-n;n", "}(-n)"));
    let (updated, file) = checked(&fixed);
    let target = updated
        .queries()
        .definition_at(file, fixed.find("-n").unwrap() + 1, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(target.origin.range.start, fixed.find("n: i32").unwrap());
}

#[test]
fn lifetime_includes_captures_interpolation_and_indexed_writes() {
    let (view, file) = checked(UNSAFE);
    for name in [
        "frozen",
        "lazy",
        "i",
        "twice",
        "captured",
        "contextual",
        "inferred",
        "duplicate",
        "delayed",
        "rhs",
        "assigned",
        "annotated",
        "mutable",
    ] {
        let keyword = if name == "mutable" { "var" } else { "val" };
        let at = UNSAFE
            .find(&format!(
                "{keyword} {name}{}",
                if name == "annotated" { ":" } else { " " }
            ))
            .unwrap()
            + 4;
        assert_eq!(
            plan(&view, file, Span::new(at, at + name.len())),
            None,
            "{name}"
        );
    }
    // A call and a lazy static read are safe when neither is delayed past
    // another operand. They still execute exactly once.
    for (name, value, consumer) in [
        ("effect", "next()", "once"),
        ("global", "GLOBAL", "earlier"),
    ] {
        let action = plan(&view, file, select(UNSAFE, name)).unwrap();
        let edited = apply(UNSAFE, &action);
        assert_eq!(
            edited,
            UNSAFE.replace(
                &format!("val {name} = {value};\n    val {consumer} = {name};"),
                &format!("val {consumer} = {value};")
            )
        );
        checked(&edited);
    }
    // Removing just the late references makes each immediately following read eligible.
    let single = UNSAFE
        .replace("bag[i]", "bag[k]")
        .replace("{twice}", "{first}")
        .replace("|| captured", "|| second");
    let (view, file) = checked(&single);
    for part in ["i = k", "twice =", "captured ="] {
        let at = single.find(part).unwrap();
        let action = plan(&view, file, Span::new(at, at)).unwrap_or_else(|| panic!("{part}"));
        checked(&apply(&single, &action));
    }
}

#[test]
fn reject_trivia_and_constructor_recovery_even_when_spelling_matches() {
    for text in [
        SIMPLE.replace("a + b;", "a + b;\u{a0}/* note */"),
        SIMPLE.replace("a + b;", "a /* note */ + b;"),
        SIMPLE.replace("val sum", "// note\n    val sum"),
        SIMPLE.replace("val sum", "val (sum)"),
        format!("struct sum;\n{SIMPLE}"),
    ] {
        let (view, file) = project(&text);
        let at = text.find("sum *").unwrap();
        assert_eq!(plan(&view, file, Span::new(at, at + 3)), None, "{text}");
    }
}
