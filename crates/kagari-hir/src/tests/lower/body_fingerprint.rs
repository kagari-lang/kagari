use kagari_source::source::SourceFile;

use crate::{
    hir::{
        expr::ExprKind,
        ids::{BodyOwner, ExprId, FunctionId},
        item::Module,
        pattern::PatternKind,
        stmt::StmtKind,
    },
    lower::lower_module,
    tests::common::lower_ok,
};

const SOURCE: &str = include_str!("../../../tests/fixtures/lower/body_fingerprint.kgr");

fn function(module: &Module, name: &str) -> FunctionId {
    module
        .headers
        .functions
        .iter()
        .find(|row| row.name == name)
        .unwrap()
        .id
}

fn hash(module: &Module, name: &str) -> [u8; 32] {
    module
        .body_content_hash(BodyOwner::Function(function(module, name)))
        .unwrap()
}

fn inspect_parts(module: &Module) -> (FunctionId, ExprId) {
    let outer = function(module, "inspect");
    let root = module.function_body(outer).unwrap();
    let block = module.block(root);
    let StmtKind::Function(local) = module.stmt(block.statements().next().unwrap()).kind else {
        panic!("expected named local function");
    };
    (local, block.tail_expr().unwrap())
}

#[test]
fn body_content_hash_ignores_lowering_identity_trivia_and_shifted_function_links() {
    let original = lower_ok(SOURCE);
    let fresh = lower_module(&SourceFile::new("different.kgr", SOURCE));
    assert_ne!(original.source.id(), fresh.source.id());
    assert_ne!(original.module.nodes.arena(), fresh.module.nodes.arena());
    let expected = hash(&original.module, "inspect");
    assert_eq!(expected, hash(&fresh.module, "inspect"));

    let trivia = SOURCE
        .replace("api::run", "api :: /* comment */ run")
        .replace("api::tag", "api :: /* comment */ tag")
        .replace("inner(value)", "inner( value )");
    let shifted = lower_ok(&format!("\n\n{trivia}"));
    assert_eq!(expected, hash(&shifted.module, "inspect"));
    let (_, old_tail) = inspect_parts(&original.module);
    let (_, new_tail) = inspect_parts(&shifted.module);
    let original_span = original.module.expr_span(old_tail);
    let shifted_span = shifted.module.expr_span(new_tail);
    assert!(shifted_span.start > original_span.start);
    assert_eq!(
        &original.source.text()[original_span.start..original_span.end],
        "inner(value)"
    );
    assert_eq!(
        &shifted.source.text()[shifted_span.start..shifted_span.end],
        "inner( value )"
    );
    assert_eq!(shifted.module.nodes.try_expr_span(old_tail), None);

    let inserted = lower_ok(&format!(
        "fn sibling(other: bool) {{ static val moved: i32 = 0; other; }}\n\n{SOURCE}"
    ));
    let (old_link, _) = inspect_parts(&original.module);
    let (new_link, _) = inspect_parts(&inserted.module);
    assert_ne!(old_link, new_link);
    assert_ne!(
        original.module.headers.functions[old_link.index()].params[0]
            .ty
            .index(),
        inserted.module.headers.functions[new_link.index()].params[0]
            .ty
            .index(),
    );
    assert_eq!(expected, hash(&inserted.module, "inspect"));
    assert_eq!(
        hash(&original.module, "inner"),
        hash(&inserted.module, "inner")
    );
    assert_eq!(
        original
            .module
            .body_content_hash(BodyOwner::Function(function(&original.module, "no_body"))),
        None
    );
}

#[test]
fn body_content_hash_tracks_retained_structure_and_local_function_content() {
    let original = lower_ok(SOURCE);
    let expected = hash(&original.module, "inspect");
    for (from, to) in [
        ("input + 1", "input - 1"),
        ("seed: i32 = 1", "seed: i32 = 2"),
        ("input: i32", "input: i64"),
        ("api::tag", "api::other"),
        ("api::run", "api::start"),
        ("[first, last]", "[first: last]"),
        ("[first, last]", "[first; last]"),
        ("Dual<i32>", "Dual<i64>"),
        ("Dual<i32>", "Other<i32>"),
        ("::<i32, bool>", "::<bool, i32>"),
        ("(first, last)", "(last, first)"),
        ("(first, .., last)", "(.., first, last)"),
        (r#"b"AB""#, r#"b"AC""#),
    ] {
        let changed = lower_ok(&SOURCE.replacen(from, to, 1));
        assert_ne!(expected, hash(&changed.module, "inspect"), "{from} -> {to}");
    }
}

#[test]
fn qualified_pattern_parentheses_change_body_identity() {
    let source = include_str!("../../../tests/fixtures/lower/structured_body_paths.kgr");
    let bare = lower_ok(source);
    let positional = lower_ok(&source.replace("::None =>", "::None() =>"));
    for (module, expected_bare) in [(&bare.module, true), (&positional.module, false)] {
        let fields = module
            .nodes
            .patterns()
            .find_map(|(_, pattern)| match pattern.kind {
                PatternKind::EnumVariant { path, fields } if path.terminal() == Some("None") => {
                    Some(fields)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(fields.is_bare(), expected_bare);
        assert!(fields.elements.is_empty());
        assert_eq!(fields.rest, None);
        assert!(fields.slots(0).is_some());
        assert!(fields.slots(1).is_none());
    }
    assert_ne!(
        hash(&bare.module, "inspect"),
        hash(&positional.module, "inspect")
    );
}

#[test]
fn body_content_hash_retains_rejected_projection_binding_names() {
    let source = SOURCE.replace(
        "val bytes =",
        "val bytes: <T as Family>::Item<i32, Bogus = bool> =",
    );
    let original = lower_ok(&source);
    let renamed = lower_ok(&source.replace("Bogus = bool", "Other = bool"));
    assert_ne!(
        hash(&original.module, "inspect"),
        hash(&renamed.module, "inspect")
    );
}

#[test]
fn body_content_hash_retains_missing_expressions_and_patterns() {
    let source = include_str!("../../../tests/fixtures/lower/receiver_recovery.kgr");
    let recovered = lower_module(&SourceFile::new("recovered.kgr", source));
    let repaired = lower_module(&SourceFile::new(
        "repaired.kgr",
        source.replace("val x = ;", "val x = ();"),
    ));
    let module = &recovered.module;
    let row = &module.headers.functions[function(module, "missing").index()];
    let block = module.block(module.function_body(row.id).unwrap());
    let StmtKind::Binding { initializer, .. } =
        module.stmt(block.statements().next().unwrap()).kind
    else {
        panic!("expected binding with recovered initializer");
    };
    assert!(matches!(module.expr(initializer).kind, ExprKind::Missing));
    assert_ne!(hash(module, "missing"), hash(&repaired.module, "missing"));

    let damaged = source.replace("val x = ;", "val P { n: } = value;");
    let anchor = damaged.find("} = value").unwrap();
    let gap = lower_module(&SourceFile::new("gap.kgr", damaged.clone()));
    let wildcard = lower_module(&SourceFile::new(
        "wildcard.kgr",
        damaged.replace("n: }", "n: _ }"),
    ));
    let (id, _) = gap
        .module
        .nodes
        .patterns()
        .find(|(_, p)| matches!(p.kind, PatternKind::Missing))
        .expect("missing field pattern");
    let span = gap.module.pattern_span(id);
    assert_eq!((span.start, span.end), (anchor, anchor));
    assert_ne!(
        hash(&gap.module, "missing"),
        hash(&wildcard.module, "missing")
    );
}
