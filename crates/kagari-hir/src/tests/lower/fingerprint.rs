use crate::{hir::item::Module, lower::lower_module, tests::common::lower_ok};
use kagari_source::source::SourceFile;

const SOURCE: &str = include_str!("../../../tests/fixtures/lower/items_fingerprint.kgr");

fn edit(source: &str, from: &str, to: &str) -> String {
    assert_eq!(
        source.matches(from).count(),
        1,
        "edit did not select one fragment: {from}"
    );
    source.replacen(from, to, 1)
}

fn fingerprint(source: &str) -> [u8; 32] {
    lower_ok(source).module.items_fingerprint()
}

#[test]
fn items_fingerprint_ignores_source_identity_and_header_trivia() {
    let first = lower_ok(SOURCE);
    let fresh = lower_module(&SourceFile::new("another.kgr", SOURCE));
    assert_ne!(first.source.id(), fresh.source.id());
    assert_ne!(first.module.nodes.arena(), fresh.module.nodes.arena());
    let expected = first.module.items_fingerprint();
    assert_eq!(expected, fresh.module.items_fingerprint());

    let text = edit(SOURCE, "api::tag", "api :: /* keep :: here */ tag");
    let text = edit(
        &text,
        "T::Entry: api::Ready",
        "T /* bound */ :: Entry : api :: Ready",
    );
    let shifted = lower_ok(&format!("// Shift all source sites.\n{text}"));
    assert_ne!(
        first.module.item_site(first.module.headers.items[0]),
        shifted.module.item_site(shifted.module.headers.items[0]),
    );
    for lowered in [&first, &shifted] {
        let (_, site) = lowered.module.attribute_sites().next().unwrap();
        let [argument] = &*site.arguments else {
            panic!("one metadata argument");
        };
        assert_eq!(
            argument.start,
            lowered.source.text().find("tags =").unwrap()
        );
    }
    assert_eq!(expected, shifted.module.items_fingerprint());
}

#[test]
fn items_fingerprint_ignores_bodies_even_when_they_allocate_local_headers() {
    let text = edit(
        SOURCE,
        "    3\n",
        "    #[demo::tag]\n    fn local<U: Different>(x: U) -> U { x }\n    local(30)\n",
    );
    let text = edit(&text, "BASE: i32 = 1", "BASE: i32 = 10");
    let text = edit(&text, "COUNTER: i32 = 2", "COUNTER: i32 = seed()");
    let text = edit(&text, "LIMIT: i32 = 4", "LIMIT: i32 = 40");
    let text = edit(&text, "    5\n", "    50\n");
    let text = edit(
        &text,
        "fn child() {}",
        "fn another_child() -> bool { true }",
    );
    let original = lower_ok(SOURCE);
    let changed = lower_ok(&text);
    assert_ne!(
        original.module.headers.functions.len(),
        changed.module.headers.functions.len()
    );
    assert_ne!(
        original.module.headers.attributes.len(),
        changed.module.headers.attributes.len()
    );
    let inspect = |module: &Module| {
        let function = module
            .headers
            .functions
            .iter()
            .find(|row| row.name == "inspect")
            .unwrap();
        (function.id.index(), function.params[0].ty.index())
    };
    let (old_function, old_type) = inspect(&original.module);
    let (new_function, new_type) = inspect(&changed.module);
    assert_ne!(old_function, new_function);
    assert_ne!(old_type, new_type);
    assert_eq!(
        original.module.items_fingerprint(),
        changed.module.items_fingerprint()
    );
}

#[test]
fn items_fingerprint_changes_with_bounds_and_type_arguments() {
    let expected = fingerprint(SOURCE);
    for (from, to) in [
        ("Reader<i32, Item = bool>", "Reader<i64, Item = bool>"),
        ("Reader<i32, Item = bool>", "Reader<Item = bool, i32>"),
        ("Item = bool", "Output = bool"),
        ("Item = bool", "Item = i32"),
        ("Family<i32>>::Entry<bool>", "Family<i32>>::Entry<i32>"),
        ("Fn (i32) -> bool", "Fn ((i32, bool)) -> bool"),
        ("T::Entry: api::Ready", "T::Other: api::Ready"),
        ("T::Entry: api::Ready", "T::Entry: api::Other"),
        ("(bool, i64)", "(i64, bool)"),
        ("= U;", "= [U];"),
    ] {
        assert_ne!(
            expected,
            fingerprint(&edit(SOURCE, from, to)),
            "{from} -> {to}"
        );
    }
}

#[test]
fn items_fingerprint_retains_rejected_projection_binding_names() {
    let original = edit(SOURCE, "::Entry<bool>", "::Entry<bool, Bogus = i64>");
    let renamed = edit(&original, "Bogus = i64", "Other = i64");
    assert_ne!(fingerprint(&original), fingerprint(&renamed));
}

#[test]
fn items_fingerprint_changes_with_order_and_header_metadata() {
    let expected = fingerprint(SOURCE);
    for (from, to) in [
        (
            "const BASE: i32 = 1;\n\nstatic var COUNTER: i32 = 2;",
            "static var COUNTER: i32 = 2;\n\nconst BASE: i32 = 1;",
        ),
        ("Read as Reader, detail::*", "detail::*, Read as Reader"),
        ("Read as Reader", "Read as Other"),
        ("native struct External", "host struct External"),
        ("pub var value", "pub val value"),
        ("const LIMIT: i32 = 4;", "const LIMIT: i32;"),
        ("fn required(self);", "fn required(self) {}"),
        ("api::tag", "api::different"),
        (r#""two words""#, r#""twowords""#),
    ] {
        assert_ne!(
            expected,
            fingerprint(&edit(SOURCE, from, to)),
            "{from} -> {to}"
        );
    }

    // Moving the same attribute across members changes its target, not its payload/order.
    let empty = edit(SOURCE, "    Empty,", "    #[codec::skip]\n    Empty,");
    let full = edit(SOURCE, "    Full(T),", "    #[codec::skip]\n    Full(T),");
    assert_ne!(fingerprint(&empty), fingerprint(&full));

    let text = edit(
        SOURCE,
        "    #[demo::tag]\n    const LIMIT",
        "    const LIMIT",
    );
    let text = edit(
        &text,
        "    type Item<T:",
        "    #[demo::tag]\n    type Item<T:",
    );
    assert_ne!(expected, fingerprint(&text));
}

#[test]
fn value_modifier_changes_an_all_val_header_and_retains_token_sites() {
    let source = edit(SOURCE, "pub var value", "pub val value");
    let ordinary = lower_ok(&source);
    let record = &ordinary.module.headers.structs[0];
    assert!(!record.is_value);
    assert_eq!(ordinary.module.value_modifier_span(record.id), None);

    let source = edit(&source, "struct Record", "value struct Record");
    let value = lower_ok(&source);
    let record = &value.module.headers.structs[0];
    assert!(record.is_value);
    assert_ne!(
        ordinary.module.items_fingerprint(),
        value.module.items_fingerprint()
    );
    let modifier = value.module.value_modifier_span(record.id).unwrap();
    assert_eq!(modifier.start, source.find("value struct").unwrap());
    assert_eq!(&source[modifier.start..modifier.end], "value");
    let binding = value
        .module
        .field_binding_span(record.fields[0].id)
        .unwrap();
    assert_eq!(&source[binding.start..binding.end], "val");
}
