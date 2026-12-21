use super::*;

#[test]
fn parent_order_does_not_change_the_assumption_fixed_point() {
    let tags = (0..1362).map(|i| format!("T{i:05}")).collect::<Vec<_>>();
    let leaves = tags
        .iter()
        .map(|name| format!("trait {name} {{}}\n"))
        .collect::<String>();
    for parents in ["A1 + Z", "Z + A1"] {
        let source = format!(
            "{leaves}trait Shared {{ type Item; fn value(self) -> Self::Item; }}
            trait A1: Shared<Item = i32> + {} {{}}
            trait Z: Shared<Item = i32> {{}}
            trait A0: {parents} {{}}
            fn pick<T: A0>(x: T) -> i32 {{ x.value() }}",
            tags.join(" + ")
        );
        let file = SourceFile::new("parents.kgr", source);
        let analysis = analyze_source(&file)
            .unwrap()
            .into_checked()
            .expect("one shared ancestor");
        let call = analysis
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, _)| analysis.typed.type_table.call_resolution(id))
            .expect("checked inherited method");
        assert_eq!(
            call.signature.as_ref().unwrap().return_type,
            Ty::builtin(BuiltinType::I32)
        );
    }
}

#[test]
fn inherited_interface_call_keeps_the_declaring_traits_arguments() {
    let lowered = common::lower_ok(include_str!(
        "../../../../tests/fixtures/typeck/traits/applied-interface.kgr"
    ));
    let names = resolve_names(&lowered).unwrap().into_checked().unwrap();
    let typed = check_module(&lowered, &names)
        .into_checked()
        .expect("a non-generic method can use its declaring trait's arguments");
    let call = lowered
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| typed.type_table.call_resolution(id))
        .expect("checked interface call");
    let CallTarget::TraitMethod { method, interface } = &call.target else {
        panic!("expected trait method, got {:?}", call.target);
    };
    assert_eq!(method.parent(), Some(&interface.declaration));
    let echo = typed
        .signatures
        .functions()
        .iter()
        .find(|fun| fun.name == "echo")
        .unwrap();
    let TyKind::SelfType(owner) = echo.params[0].ty.kind() else {
        panic!("expected declared Self receiver");
    };
    assert_eq!(owner, &interface.declaration);
    assert_eq!(interface.arguments, [Ty::builtin(BuiltinType::I32)]);
    assert!(call.type_arguments.is_empty());
    assert_eq!(
        call.signature.as_ref().unwrap().return_type,
        Ty::builtin(BuiltinType::I32)
    );
}
