use crate::{
    hir::{
        attribute::{
            AssociatedOwner, AttributeArgument, AttributeForm, AttributePayload, AttributeTarget,
            AttributeValue,
        },
        expr::{ExprKind, ExprPath},
        ids::{BodyOwner, HirOwner},
        item::{
            Item,
            function::{FunctionImplementation, FunctionKind},
        },
        nodes::BodyRoot,
        pattern::{PatternBound, PatternKind},
        place::PlaceKind,
        stmt::StmtKind,
        ty::{TypeArgument, TypeKind},
        writeability::Writeability,
    },
    tests::common,
};
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};
use kagari_syntax::{
    ast::views::ItemView,
    parser::{self, ParseLimits, ParseOptions},
};
use kagari_types::visibility::Visibility;
use std::sync::Arc;

mod body_fingerprint;
mod fingerprint;

#[test]
fn test_items_are_selected_before_registration_in_the_same_parse() {
    let source = Arc::new(SourceFile::new(
        "selection.kgr",
        include_str!("../../tests/fixtures/lower/test_selection.kgr"),
    ));
    let cancel = Default::default();
    let parsed = parser::parse(&source, ParseOptions::default(), &cancel).unwrap();
    assert!(
        parsed.diagnostics().is_empty(),
        "{:?}",
        parsed.diagnostics()
    );
    for (test, names, attributes) in [
        (false, &["ordinary"][..], &["tool::test"][..]),
        (
            true,
            &["score", "combined", "ordinary"][..],
            &["test", "test", "tool::test"][..],
        ),
    ] {
        let lowered =
            crate::lower::lower_module_controlled(source.clone(), &parsed.module(), test, &cancel);
        let headers = &lowered.module.headers;
        assert_eq!(headers.type_aliases.len(), usize::from(test));
        assert_eq!(
            headers
                .functions
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            names
        );
        assert_eq!(
            headers
                .attributes
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            attributes
        );
        for (index, fact) in headers.attributes.iter().enumerate() {
            assert_eq!(
                fact.target,
                AttributeTarget::Item(Item::Function(headers.functions[index].id))
            );
        }
    }
}

#[test]
fn declaration_only_functions_do_not_acquire_script_bodies() {
    let source = Arc::new(SourceFile::new(
        "declarations.kgr",
        include_str!("../../tests/fixtures/lower/declaration_only_functions.kgr"),
    ));
    let cancel = Default::default();
    let parsed = parser::parse(&source, ParseOptions::default(), &cancel).unwrap();
    assert!(parsed.diagnostics().is_empty());
    let lowered = crate::lower::lower_module_controlled(source, &parsed.module(), false, &cancel);
    let [native, required, script] = lowered.module.headers.functions.as_slice() else {
        panic!("three declarations expected");
    };
    // Explicit Native syntax selects a declaration kind, not installation authority.
    assert!(matches!(
        native.implementation,
        FunctionImplementation::Native
    ));
    assert_eq!(required.implementation, FunctionImplementation::Required);
    assert_eq!(script.implementation, FunctionImplementation::Script);
    for function in [native, required, script] {
        assert_eq!(
            lowered
                .module
                .nodes
                .body_root(BodyOwner::Function(function.id))
                .is_some(),
            function.implementation == FunctionImplementation::Script,
        );
        for (index, parameter) in function.params.iter().enumerate() {
            assert_eq!(parameter.id.index(), index);
            assert_eq!(
                parameter.id.owner(),
                HirOwner::Body(BodyOwner::Function(function.id))
            );
            assert!(std::ptr::eq(
                lowered.module.parameter(parameter.id),
                parameter
            ));
            let span = lowered.module.parameter_site(parameter.id).name_or_full();
            assert_eq!(&lowered.source.text()[span.start..span.end], parameter.name);
        }
    }
    assert_eq!(native.params[0].name, "value");
    assert_eq!(required.params[0].name, "self");
    assert_eq!(required.params[1].name, "value");
    assert!(
        matches!(&lowered.module.type_ref(required.params[0].ty).kind, TypeKind::Named(path) if path.single_name() == Some("Self"))
    );
    assert!(
        matches!(&lowered.module.type_ref(native.params[0].ty).kind, TypeKind::Named(path) if path.single_name() == Some("i32"))
    );
    let script_body = lowered
        .module
        .block(lowered.module.function_body(script.id).unwrap());
    assert!(script_body.statements().len() == 0);
    assert_eq!(script_body.tail_expr(), None);
    let methods = &lowered.module.headers.traits[0].methods;
    assert!(!methods[0].has_default);
    assert!(methods[1].has_default);
}

#[test]
fn type_paths_keep_segments_projection_children_and_recovered_argument_order() {
    let lowered = common::lower_ok(include_str!(
        "../../tests/fixtures/lower/structured_type_paths.kgr"
    ));
    let module = &lowered.module;
    let function = &module.headers.functions[0];
    let type_kind = |id| module.type_ref(id).kind;
    let names = |id| type_kind(id).path().unwrap().iter().collect::<Vec<_>>();
    assert_eq!(names(function.params[0].ty), ["model", "Value"]);

    let bound = module
        .headers
        .generic_parameter(function.generic_params[0])
        .bounds[0]
        .ty;
    let TypeKind::Generic {
        path,
        arguments,
        callable_syntax: false,
    } = type_kind(bound)
    else {
        panic!("expected applied trait bound");
    };
    assert!(path.iter().eq(["api", "contracts", "Read"]));
    let mut arguments = arguments.entries();
    let (
        Some(TypeArgument::Binding("Item", item_ty)),
        Some(TypeArgument::Positional(input)),
        Some(TypeArgument::Binding("Other", other_ty)),
        None,
    ) = (
        arguments.next(),
        arguments.next(),
        arguments.next(),
        arguments.next(),
    )
    else {
        panic!("expected both bindings and the interleaved positional argument");
    };
    assert_eq!(names(item_ty), ["model", "Value"]);
    assert_eq!(names(input), ["i32"]);
    assert_eq!(names(other_ty), ["bool"]);

    let TypeKind::Projection {
        receiver,
        trait_ref,
        member,
        arguments,
    } = type_kind(function.params[1].ty)
    else {
        panic!("expected qualified projection");
    };
    for (id, segments, argument) in [
        (receiver, &["model", "Cell"][..], "T"),
        (trait_ref, &["api", "contracts", "Family"][..], "i32"),
    ] {
        let TypeKind::Generic {
            path, arguments, ..
        } = type_kind(id)
        else {
            panic!("expected applied projection qualifier");
        };
        assert!(path.iter().eq(segments.iter().copied()));
        let mut entries = arguments.entries();
        let (Some(TypeArgument::Positional(ty)), None) = (entries.next(), entries.next()) else {
            panic!("expected one projection qualifier argument");
        };
        assert_eq!(names(ty), [argument]);
    }
    assert_eq!(member, "Item");
    let mut entries = arguments.entries();
    let (Some(TypeArgument::Positional(input)), Some(TypeArgument::Binding("Bogus", ty)), None) =
        (entries.next(), entries.next(), entries.next())
    else {
        panic!("expected the projection to retain both authored arguments");
    };
    assert_eq!(names(input), ["bool"]);
    assert_eq!(names(ty), ["i64"]);

    let take = &module.headers.functions[1];
    let bound = module
        .headers
        .generic_parameter(take.generic_params[0])
        .bounds[0]
        .ty;
    let TypeKind::Generic {
        path,
        arguments,
        callable_syntax: true,
    } = type_kind(bound)
    else {
        panic!("expected callable trait syntax, not a function type");
    };
    assert_eq!(path.single_name(), Some("Fn"));
    let mut entries = arguments.entries();
    let (
        Some(TypeArgument::Positional(input)),
        Some(TypeArgument::Binding("Output", output)),
        None,
    ) = (entries.next(), entries.next(), entries.next())
    else {
        panic!("expected the normalized callable inputs and output");
    };
    let TypeKind::Tuple(inputs) = type_kind(input) else {
        panic!("callable inputs are normalized to a single tuple");
    };
    assert!(inputs.iter().map(names).eq([["i32"], ["bool"]]));
    assert_eq!(names(output), ["i64"]);
    assert!(
        inputs
            .iter()
            .chain([input, output])
            .all(|id| id.owner() == HirOwner::Declaration)
    );

    let body = module.function_body(take.id).unwrap();
    let binding = module.block(body).statements().next().unwrap();
    let StmtKind::Binding {
        ty: Some(annotation),
        ..
    } = module.stmt(binding).kind
    else {
        panic!("expected an annotated body binding");
    };
    let TypeKind::Function { params, result } = type_kind(annotation) else {
        panic!("expected a lowercase function type");
    };
    let mut params = params.iter();
    let (Some(array), Some(tuple), None) = (params.next(), params.next(), params.next()) else {
        panic!("expected two ordered function parameters");
    };
    let TypeKind::Array(element) = type_kind(array) else {
        panic!("expected a positional array element");
    };
    let TypeKind::Tuple(elements) = type_kind(tuple) else {
        panic!("expected a tuple in the second parameter slot");
    };
    assert_eq!(names(element), ["i32"]);
    assert!(elements.iter().map(names).eq([["i64"], ["bool"]]));
    assert!(matches!(type_kind(result), TypeKind::Tuple(unit) if unit.is_empty()));
    assert!(
        elements
            .iter()
            .chain([annotation, array, tuple, element, result])
            .all(|id| id.owner() == body.owner() && id.arena() == body.arena())
    );
}

#[test]
fn body_paths_keep_constructor_members_separate_from_applied_receivers() {
    let text = include_str!("../../tests/fixtures/lower/structured_body_paths.kgr");
    let lowered = common::lower_ok(text);
    let module = &lowered.module;
    let nodes = &module.nodes;
    let expr_path = |source: &str| {
        nodes
            .expressions()
            .find_map(|(id, expr)| {
                let span = module.expr_span(id);
                if &text[span.start..span.end] != source {
                    return None;
                }
                match expr.kind {
                    ExprKind::Name { path } | ExprKind::StructInit { path, .. } => Some(path),
                    _ => None,
                }
            })
            .unwrap()
    };
    let ExprPath::Plain(path) = expr_path("api::Choice::None") else {
        panic!("bare name must not acquire an application");
    };
    assert!(path.qualifier().iter().eq(["api", "Choice"]));
    assert_eq!(path.terminal(), Some("None"));
    for (source, base, terminal) in [
        ("api::Choice<i32>::None", ["api", "Choice"], Some("None")),
        (
            "api::Choice<i32>::Named { value }",
            ["api", "Choice"],
            Some("Named"),
        ),
        ("model::Cell<i32> { value }", ["model", "Cell"], None),
    ] {
        let path = expr_path(source);
        let ExprPath::Applied {
            application,
            member,
        } = path
        else {
            panic!("{source}: expected explicit application");
        };
        assert_eq!(member, terminal);
        assert_eq!(
            module
                .type_ref(application)
                .kind
                .path()
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            base
        );
        assert_eq!(path.names(nodes).terminal(), terminal.or(Some(base[1])));
    }
    let ExprPath::Qualified {
        projection,
        constructor_application: None,
    } = expr_path("<model::Cell<i32> as api::Read>::read")
    else {
        panic!("expected a qualified receiver");
    };
    let TypeKind::Projection {
        receiver,
        trait_ref,
        member,
        ..
    } = module.type_ref(projection).kind
    else {
        panic!("expected projection syntax");
    };
    assert_eq!(
        module
            .type_ref(receiver)
            .kind
            .path()
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        ["model", "Cell"]
    );
    assert_eq!(
        module
            .type_ref(trait_ref)
            .kind
            .path()
            .unwrap()
            .iter()
            .collect::<Vec<_>>(),
        ["api", "Read"]
    );
    assert_eq!(member, "read");

    let (_, place) = nodes.places().next().unwrap();
    assert!(matches!(place.kind, PlaceKind::Name(path)
        if path.qualifier().iter().eq(["storage"]) && path.terminal() == Some("current")));
    for (qualifier, terminal, named) in [
        (&["api", "Choice"][..], "Some", false),
        (&["api", "Choice"][..], "Named", true),
        (&["api", "Choice"][..], "None", false),
        (&["model"][..], "Cell", true),
    ] {
        assert!(nodes.patterns().any(|(_, pattern)| {
            let (path, actual) = match pattern.kind {
                PatternKind::Struct { path, .. } => (path, true),
                PatternKind::EnumVariant { path, .. } => (path, false),
                _ => return false,
            };
            path.qualifier().iter().eq(qualifier.iter().copied())
                && path.terminal() == Some(terminal)
                && actual == named
        }));
    }
    let (id, start, end) = nodes
        .patterns()
        .find_map(|(id, pattern)| match pattern.kind {
            PatternKind::Range {
                start: PatternBound::Path(start),
                end: PatternBound::Path(end),
                inclusive: true,
            } => Some((id, start, end)),
            _ => None,
        })
        .expect("inclusive range with two written paths");
    let span = module.pattern_span(id);
    assert_eq!(&text[span.start..span.end], "api::limits::MIN..=MAX");
    assert!(start.qualifier().iter().eq(["api", "limits"]));
    assert_eq!(start.terminal(), Some("MIN"));
    assert_eq!(end.single_name(), Some("MAX"));
}

#[test]
fn rejected_pattern_applications_do_not_recover_as_bare_names() {
    let source = include_str!("../../tests/fixtures/lower/structured_body_paths.kgr")
        .replace("::Some(value)", "::Some::<i32>(Tag::<bool>)")
        .replace("::Named { value } =>", "::Named::<u8> { value } =>")
        .replace("::None =>", "::None::<_> =>");
    let file = Arc::new(SourceFile::new("recover.kgr", source.as_str()));
    let cancel = Default::default();
    let parsed = parser::parse(&file, ParseOptions::default(), &cancel).unwrap();
    let rejected_arguments = parsed.diagnostics().iter().map(|error| {
        assert!(matches!(
            error.kind,
            DiagnosticKind::UnsupportedSyntax { .. }
        ));
        error.span.unwrap().start
    });
    assert!(rejected_arguments.eq(source.match_indices("::<").map(|(start, _)| start + 2)));
    let lowered = crate::lower::lower_module_controlled(file, &parsed.module(), false, &cancel);
    let nodes = &lowered.module.nodes;
    let rejected = nodes.patterns().filter_map(|(id, pattern)| {
        let span = nodes.pattern_span(id);
        matches!(pattern.kind, PatternKind::Missing).then_some(&source[span.start..span.end])
    });
    assert!(rejected.eq(["Tag::<bool>", "api::Choice::None::<_>"]));
    assert!(!nodes.locals().any(|(_, local)| local.name == "Tag"));
}

#[test]
fn missing_applied_member_does_not_erase_explicit_type_syntax() {
    let text = "fn recover() { api::Choice<i32>::; }";
    let source = Arc::new(SourceFile::new("recover.kgr", text));
    let cancel = Default::default();
    let parsed = parser::parse(&source, ParseOptions::default(), &cancel).unwrap();
    assert!(
        parsed
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(diagnostic.kind, DiagnosticKind::ExpectedFunctionName))
    );
    let lowered = crate::lower::lower_module_controlled(source, &parsed.module(), false, &cancel);
    let module = &lowered.module;
    let (_, expr) = module.nodes.expressions().next().unwrap();
    let ExprKind::Name {
        path:
            path @ ExprPath::Applied {
                application,
                member: Some(""),
            },
    } = &expr.kind
    else {
        panic!("missing member must retain the base application: {expr:?}");
    };
    assert!(path.names(&module.nodes).iter().eq(["api", "Choice", ""]));
    assert!(matches!(&module.type_ref(*application).kind,
        TypeKind::Generic { path, arguments, .. } if path.iter().eq(["api", "Choice"]) && arguments.positional().count() == 1));
}

#[test]
fn attributes_preserve_structured_metadata_and_typed_targets() {
    let source = include_str!("../../tests/fixtures/lower/attributes.kgr");
    let lowered = common::lower_ok(source);
    let [bare, empty_args, attribute, empty_list, rest @ ..] =
        lowered.module.headers.attributes.as_slice()
    else {
        panic!("attribute facts expected");
    };
    let module = &lowered.module;
    let contract = &module.headers.traits[0];
    let implementation = &module.headers.impls[0];
    let trait_owner = AssociatedOwner::Trait(contract.id);
    let impl_owner = AssociatedOwner::Impl(implementation.id);
    let function = AttributeTarget::Item(Item::Function(module.headers.functions[0].id));
    assert_eq!(
        module
            .headers
            .attributes
            .iter()
            .map(|fact| fact.target)
            .collect::<Vec<_>>(),
        [
            function,
            function,
            function,
            AttributeTarget::Field(module.headers.structs[0].fields[0].id),
            AttributeTarget::Use(module.headers.uses[0].id),
            AttributeTarget::Item(Item::Trait(contract.id)),
            AttributeTarget::AssociatedConst {
                owner: trait_owner,
                index: 0
            },
            AttributeTarget::AssociatedType {
                owner: trait_owner,
                index: 0
            },
            AttributeTarget::Item(Item::Function(contract.methods[0].function)),
            AttributeTarget::AssociatedConst {
                owner: trait_owner,
                index: 1
            },
            AttributeTarget::Item(Item::Impl(implementation.id)),
            AttributeTarget::AssociatedType {
                owner: impl_owner,
                index: 0
            },
            AttributeTarget::AssociatedConst {
                owner: impl_owner,
                index: 0
            },
            AttributeTarget::Item(Item::Function(implementation.methods[0].function)),
            AttributeTarget::Variant(module.headers.enums[0].variants[1].id),
        ]
    );
    let starts: Vec<_> = module.attributes().map(|(_, span)| span.start).collect();
    assert!(starts.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(contract.associated_consts[0].name, "REQUIRED");
    assert_eq!(contract.associated_consts[0].initializer, None);
    assert_eq!(contract.associated_types[0].name, "Output");
    assert_eq!(contract.associated_types[0].ty, None);
    let default = module.constant(contract.associated_consts[1].initializer.unwrap());
    assert_eq!(default.name, "DEFAULT");
    let site = module.associated_const_site(trait_owner, 1);
    assert_eq!(site, module.item_site(Item::Const(default.id)));
    let name = site.name.unwrap();
    assert_eq!(&source[name.start..name.end], "DEFAULT");
    let method = &contract.methods[0];
    let site = module.trait_method_site(method.id);
    assert_eq!(site, module.item_site(Item::Function(method.function)));
    let name = site.name.unwrap();
    assert_eq!(&source[name.start..name.end], "method");
    assert_eq!(module.headers.consts.len(), 2);
    assert!(
        !module
            .headers
            .attributes
            .iter()
            .any(|fact| matches!(fact.target, AttributeTarget::Item(Item::Const(_))))
    );
    assert_eq!(module.headers.uses.len(), 1);
    assert_eq!(module.headers.uses[0].imports, 0..2);
    assert_eq!(
        module.headers.imports[0].path.segments().as_slice(),
        ["sample", "first"]
    );
    assert_eq!(module.headers.imports[1].local_name(), Some("other"));
    for (fact, expected) in [
        (
            &rest[0],
            "#[demo::tag]\nuse sample::{ first, second as other };",
        ),
        (&rest[2], "#[demo::tag]\n    const REQUIRED: i32;"),
        (&rest[3], "#[demo::tag]\n    type Output;"),
        (&rest[4], "#[demo::tag]\n    fn method(self);"),
    ] {
        let range = lowered.module.attribute_target_span(fact.target);
        assert_eq!(&source[range.start..range.end], expected);
    }
    assert_eq!(bare.form, AttributeForm::Bare);
    assert_eq!(empty_args.form, AttributeForm::Arguments(Vec::new()));
    assert_eq!(
        empty_list.form,
        AttributeForm::Value(AttributeValue::List(Vec::new()))
    );
    for fact in &lowered.module.headers.attributes {
        assert_eq!(fact.name, "demo::tag");
    }
    assert_eq!(bare.target, attribute.target);
    assert_eq!(empty_args.target, attribute.target);
    let field_span = lowered.module.attribute_target_span(empty_list.target);
    assert_eq!(
        &source[field_span.start..field_span.end],
        "#[demo::tag =[]]\n    val value: i32"
    );
    let (_, site) = module.attribute_sites().nth(2).unwrap();
    let span = site.full;
    assert_eq!(
        &source[span.start..span.end],
        "#[demo::tag(name = \"answer\", tags = [1, true, sample:: /* qualifier */ tag])]"
    );
    assert!(site.arguments.iter().map(|s| &source[s.start..s.end]).eq([
        "name = \"answer\"",
        "tags = [1, true, sample:: /* qualifier */ tag]",
    ]));
    let declaration = lowered.module.attribute_target_span(attribute.target);
    assert_eq!(
        &source[declaration.start..declaration.end],
        source.split_once("\n\n").unwrap().0
    );
    assert_eq!(
        attribute.form,
        AttributeForm::Arguments(vec![
            AttributeArgument {
                name: Some("name".into()),
                value: AttributeValue::Literal("\"answer\"".into()),
            },
            AttributeArgument {
                name: Some("tags".into()),
                value: AttributeValue::List(vec![
                    AttributeArgument {
                        name: None,
                        value: AttributeValue::Literal("1".into()),
                    },
                    AttributeArgument {
                        name: None,
                        value: AttributeValue::Literal("true".into()),
                    },
                    AttributeArgument {
                        name: None,
                        value: AttributeValue::Path("sample:: /* qualifier */ tag".into()),
                    },
                ]),
            },
        ])
    );

    let source = Arc::new(SourceFile::new(
        "attributes-recovery.kgr",
        include_str!("../../tests/fixtures/lower/attributes_recovery.kgr"),
    ));
    let cancel = Default::default();
    let parsed = parser::parse(&source, ParseOptions::default(), &cancel).unwrap();
    assert!(!parsed.diagnostics().is_empty());
    let lowered =
        crate::lower::lower_module_controlled(source.clone(), &parsed.module(), false, &cancel);
    let [
        missing,
        missing_arg,
        recovered_path,
        malformed_args,
        missing_list_element,
        unclosed_args,
        unclosed_value,
        unclosed_bare,
        malformed_value,
    ] = lowered.module.headers.attributes.as_slice()
    else {
        panic!(
            "nine retained attribute facts expected: {:?}",
            lowered.module.headers.attributes
        );
    };
    assert_eq!(missing.form, AttributeForm::Value(AttributeValue::Missing));
    assert_eq!(
        missing_arg.form,
        AttributeForm::Arguments(vec![AttributeArgument {
            name: Some("key".into()),
            value: AttributeValue::Missing,
        }])
    );
    // The parser retains `sample` and leaves `::` outside that path node.
    assert_eq!(
        recovered_path.form,
        AttributeForm::Malformed {
            recovered: Some(AttributePayload::Value(AttributeValue::Path(
                "sample".into()
            ))),
        }
    );
    assert_eq!(
        malformed_value.form,
        AttributeForm::Value(AttributeValue::Malformed)
    );
    assert_eq!(
        malformed_args.form,
        AttributeForm::Malformed {
            recovered: Some(AttributePayload::Arguments(vec![
                AttributeArgument {
                    name: None,
                    value: AttributeValue::Literal("1".into()),
                },
                AttributeArgument {
                    name: None,
                    value: AttributeValue::Literal("2".into()),
                },
            ])),
        }
    );
    assert_eq!(
        missing_list_element.form,
        AttributeForm::Arguments(vec![
            AttributeArgument {
                name: None,
                value: AttributeValue::List(vec![AttributeArgument {
                    name: None,
                    value: AttributeValue::Missing,
                }]),
            },
            AttributeArgument {
                name: None,
                value: AttributeValue::Missing,
            },
            AttributeArgument {
                name: None,
                value: AttributeValue::Path("Hash".into()),
            },
        ])
    );
    let (_, site) = lowered.module.attribute_sites().nth(4).unwrap();
    let [nested, empty, name] = &*site.arguments else {
        panic!("expected three outer argument sites");
    };
    assert_eq!(&source.text()[nested.start..nested.end], "[,]");
    let comma = source.text().find(",,").unwrap() + 1;
    assert_eq!((empty.start, empty.end), (comma, comma));
    assert_eq!(&source.text()[name.start..name.end], "Hash");
    let one = AttributeArgument {
        name: None,
        value: AttributeValue::Literal("1".into()),
    };
    assert_eq!(
        unclosed_args.form,
        AttributeForm::Malformed {
            recovered: Some(AttributePayload::Arguments(vec![one.clone()])),
        }
    );
    assert_eq!(
        unclosed_value.form,
        AttributeForm::Malformed {
            recovered: Some(AttributePayload::Value(AttributeValue::List(vec![one]))),
        }
    );
    assert_eq!(
        unclosed_bare.form,
        AttributeForm::Malformed {
            recovered: Some(AttributePayload::Bare),
        }
    );
    let (_, span) = lowered.module.attributes().next().unwrap();
    assert_eq!(&source.text()[span.start..span.end], "#[demo::tag = ]");
    let (_, span) = lowered.module.attributes().nth(5).unwrap();
    assert_eq!(&source.text()[span.start..span.end], "#[demo::tag(1]");
    assert_eq!(lowered.module.headers.structs[0].fields.len(), 4);
    for (fact, field) in [
        unclosed_args,
        unclosed_value,
        unclosed_bare,
        malformed_value,
    ]
    .into_iter()
    .zip(&lowered.module.headers.structs[0].fields)
    {
        assert_eq!(fact.target, AttributeTarget::Field(field.id));
    }
    // Exhaustion after the use keyword retains an authored declaration with no tree/leaves.
    let source = Arc::new(SourceFile::new(
        "use-recovery.kgr",
        include_str!("../../tests/fixtures/lower/attributes_use.kgr"),
    ));
    let parsed = parser::parse(
        &source,
        ParseOptions {
            limits: ParseLimits {
                max_nesting: 0,
                ..Default::default()
            },
        },
        &cancel,
    )
    .unwrap();
    assert!(
        parsed.diagnostics().iter().any(|diagnostic| matches!(
            diagnostic.kind,
            DiagnosticKind::CompileLimitExceeded { .. }
        ))
    );
    let syntax = parsed.module();
    let ItemView::UseDecl(declaration) = syntax.items().next().unwrap() else {
        panic!("recovered use expected")
    };
    assert!(declaration.tree().is_none());
    let lowered = crate::lower::lower_module_controlled(source.clone(), &syntax, false, &cancel);
    let [recovered_use] = lowered.module.headers.attributes.as_slice() else {
        panic!("one recovered use attribute expected")
    };
    assert_eq!(recovered_use.form, AttributeForm::Bare);
    assert_eq!(lowered.module.headers.uses.len(), 1);
    let recovered = &lowered.module.headers.uses[0];
    assert_eq!(recovered_use.target, AttributeTarget::Use(recovered.id));
    assert_eq!(recovered.imports, 0..0);
    assert!(lowered.module.use_site(recovered.id).tree.is_none());
    assert!(lowered.module.headers.imports.is_empty());
    let range = lowered.module.attribute_target_span(recovered_use.target);
    assert_eq!(&source.text()[range.start..range.end], "#[demo::tag]\nuse");
}

#[test]
fn lowers_items_into_hir_module() {
    let lowered = common::lower_ok(include_str!("../../tests/fixtures/lower/items.kgr"));

    assert_eq!(lowered.module.headers.items.len(), 3);
    assert!(matches!(lowered.module.headers.items[0], Item::Struct(_)));
    assert!(matches!(lowered.module.headers.items[1], Item::Enum(_)));
    assert!(matches!(lowered.module.headers.items[2], Item::Function(_)));

    assert_eq!(lowered.module.headers.structs[0].name, "Player");
    assert_eq!(lowered.module.headers.structs[0].fields.len(), 2);
    assert_eq!(
        lowered.module.headers.structs[0].fields[0].writeability,
        Writeability::Val
    );
    assert_eq!(
        lowered.module.headers.structs[0].fields[1].writeability,
        Writeability::Var
    );
    assert_eq!(lowered.module.headers.enums[0].name, "Color");
    assert_eq!(lowered.module.headers.functions[0].name, "main");
}

#[test]
fn lowers_module_trait_and_impl_namespace_items() {
    let lowered = common::lower_ok(include_str!(
        "../../tests/fixtures/lower/module_trait_and_impl_namespace.kgr"
    ));

    assert_eq!(lowered.module.headers.modules.len(), 1);
    assert_eq!(lowered.module.headers.modules[0].name, "gameplay");
    assert!(!lowered.module.headers.modules[0].inline);

    assert_eq!(lowered.module.headers.traits.len(), 1);
    assert_eq!(lowered.module.headers.traits[0].name, "Display");
    assert_eq!(lowered.module.headers.traits[0].methods.len(), 1);
    let trait_method = &lowered.module.headers.traits[0].methods[0];
    assert_eq!(trait_method.name, "show");
    let trait_function = lowered
        .module
        .headers
        .functions
        .iter()
        .find(|function| function.id == trait_method.function)
        .expect("expected lowered trait method function");
    assert_eq!(
        trait_function.kind,
        FunctionKind::TraitMethod(lowered.module.headers.traits[0].id)
    );
    assert_eq!(trait_function.params[0].name, "self");

    assert_eq!(lowered.module.headers.impls.len(), 1);
    let reference = lowered.module.headers.impls[0]
        .trait_ref
        .as_ref()
        .expect("impl trait reference");
    assert!(
        matches!(&lowered.module.type_ref(reference.ty).kind, TypeKind::Named(path) if path.single_name() == Some("Display"))
    );
    let for_type = lowered.module.headers.impls[0]
        .for_type
        .expect("expected impl target type");
    assert!(matches!(
        lowered.module.type_ref(for_type).kind,
        TypeKind::Named(ref path) if path.single_name() == Some("Player")
    ));
    assert_eq!(lowered.module.headers.impls[0].methods.len(), 1);
    let impl_method = &lowered.module.headers.impls[0].methods[0];
    assert_eq!(impl_method.name, "show");
    let impl_function = lowered
        .module
        .headers
        .functions
        .iter()
        .find(|function| function.id == impl_method.function)
        .expect("expected lowered impl method function");
    assert_eq!(
        impl_function.kind,
        FunctionKind::ImplMethod(lowered.module.headers.impls[0].id)
    );
    assert_eq!(impl_function.params[0].name, "self");

    assert!(matches!(lowered.module.headers.items[0], Item::Module(_)));
    assert!(matches!(lowered.module.headers.items[1], Item::Trait(_)));
    assert!(matches!(lowered.module.headers.items[2], Item::Struct(_)));
    assert!(matches!(lowered.module.headers.items[3], Item::Impl(_)));
}

#[test]
fn lowers_function_body_expressions_and_statements() {
    let lowered = common::lower_ok(
        "fn main(value: i32) -> i32 { val next: i32 = value + 1; match next { _ => next } }",
    );
    let function = &lowered.module.headers.functions[0];

    assert_eq!(function.params.len(), 1);
    assert!(matches!(
        &lowered.module.type_ref(function.params[0].ty).kind,
        TypeKind::Named(path) if path.single_name() == Some("i32")
    ));

    let block = lowered
        .module
        .block(lowered.module.function_body(function.id).unwrap());
    let stmt = lowered.module.stmt(block.statements().next().unwrap());
    match &stmt.kind {
        StmtKind::Binding {
            pattern,
            writeability,
            ty,
            initializer,
            else_block: None,
        } => {
            assert_eq!(*writeability, Writeability::Val);
            assert!(matches!(
                &lowered.module.pattern(*pattern).kind,
                PatternKind::Name { local } if lowered.module.nodes.local(*local).name == "next"
            ));
            assert!(matches!(
                ty.map(|ty| lowered.module.type_ref(ty).kind),
                Some(TypeKind::Named(path)) if path.single_name() == Some("i32")
            ));
            assert!(matches!(
                &lowered.module.expr(*initializer).kind,
                ExprKind::Binary { .. }
            ));
        }
        other => panic!("unexpected stmt kind: {other:?}"),
    }

    let tail_expr = block.tail_expr().expect("expected tail expr");
    match &lowered.module.expr(tail_expr).kind {
        ExprKind::Match { arms, .. } => {
            assert_eq!(arms.len(), 1);
            assert!(matches!(
                lowered.module.pattern(arms.get(0).unwrap().pattern).kind,
                PatternKind::Wildcard
            ));
        }
        other => panic!("unexpected tail expr: {other:?}"),
    }

    let assign = common::lower_ok("fn main(value: i32) -> i32 { value = 1; value }");
    let assign_block = assign.module.block(
        assign
            .module
            .function_body(assign.module.headers.functions[0].id)
            .unwrap(),
    );
    match &assign
        .module
        .stmt(assign_block.statements().next().unwrap())
        .kind
    {
        StmtKind::Assign { target, .. } => {
            assert!(matches!(
                assign.module.place(*target).kind,
                PlaceKind::Name(ref path) if path.single_name() == Some("value")
            ));
        }
        other => panic!("unexpected assign stmt kind: {other:?}"),
    }

    let nested = common::lower_ok(include_str!(
        "../../tests/fixtures/lower/nested_field_assignment.kgr"
    ));
    let block = nested.module.block(
        nested
            .module
            .function_body(nested.module.headers.functions[0].id)
            .unwrap(),
    );
    match &nested.module.stmt(block.statements().nth(1).unwrap()).kind {
        StmtKind::Assign { target, .. } => {
            assert!(matches!(
                nested.module.place(*target).kind,
                PlaceKind::Field { name, .. } if name == "x"
            ));
        }
        other => panic!("unexpected nested assign stmt kind: {other:?}"),
    }
}

#[test]
fn lowers_var_binding() {
    let lowered = common::lower_ok("fn main() { var value = 1; value = 2; }");
    let function = &lowered.module.headers.functions[0];
    let block = lowered
        .module
        .block(lowered.module.function_body(function.id).unwrap());
    let stmt = lowered.module.stmt(block.statements().next().unwrap());

    match &stmt.kind {
        StmtKind::Binding {
            writeability,
            pattern,
            ..
        } => {
            assert_eq!(*writeability, Writeability::Var);
            assert!(matches!(
                &lowered.module.pattern(*pattern).kind,
                PatternKind::Name { local } if lowered.module.nodes.local(*local).name == "value"
            ));
        }
        other => panic!("unexpected stmt kind: {other:?}"),
    }
}

#[test]
fn lowers_public_const_items() {
    let lowered = common::lower_ok(
        r#"
pub const VERSION: i32 = 1;
"#,
    );

    assert_eq!(lowered.module.headers.items.len(), 1);

    let const_item = &lowered.module.headers.consts[0];
    assert_eq!(const_item.name, "VERSION");
    let site = lowered.module.item_site(Item::Const(const_item.id));
    let full = site.full;
    let name = site.name.unwrap();
    assert_eq!(
        &lowered.source.text()[full.start..full.end],
        "pub const VERSION: i32 = 1;"
    );
    assert_eq!(&lowered.source.text()[name.start..name.end], "VERSION");
    assert!(matches!(const_item.visibility, Visibility::Public));
    assert!(matches!(
        lowered
            .module
            .expr(lowered.module.const_initializer(const_item.id))
            .kind,
        ExprKind::Literal(_)
    ));
}

#[test]
fn inline_ast_lowering_owns_only_its_items_and_attributes() {
    let source = Arc::new(SourceFile::new(
        "inline.kgr",
        "// π\r\n#[demo::tag] mod a { #[demo::tag] fn f() {} mod b { #[demo::tag] fn g() {} } }",
    ));
    let parsed = parser::parse(&source, ParseOptions::default(), &Default::default())
        .expect("fresh cancellation token");
    let root = crate::lower::lower_module_controlled(
        source.clone(),
        &parsed.module(),
        false,
        &Default::default(),
    );
    let module = parsed.module();
    let ItemView::ModuleDef(child) = module.items().next().unwrap() else {
        panic!()
    };
    let view = child.body().unwrap();
    let lowered =
        crate::lower::lower_module_controlled(source.clone(), &view, false, &Default::default());
    assert!(root.module.headers.functions.is_empty());
    let [root_attribute] = root.module.headers.attributes.as_slice() else {
        panic!("root attribute expected")
    };
    assert_eq!(
        root_attribute.target,
        AttributeTarget::Item(Item::Module(root.module.headers.modules[0].id))
    );
    let [child_attribute] = lowered.module.headers.attributes.as_slice() else {
        panic!("child attribute expected")
    };
    assert_eq!(
        child_attribute.target,
        AttributeTarget::Item(Item::Function(lowered.module.headers.functions[0].id))
    );
    let range = lowered.module.attribute_target_span(child_attribute.target);
    assert_eq!(
        &source.text()[range.start..range.end],
        "#[demo::tag] fn f() {}"
    );
    let (_, span) = lowered.module.attributes().next().unwrap();
    assert_eq!(&source.text()[span.start..span.end], "#[demo::tag]");
    assert!(Arc::ptr_eq(&source, &lowered.source));
    assert_eq!(lowered.module.headers.functions.len(), 1);
    assert_eq!(lowered.module.headers.functions[0].name, "f");
    assert_eq!(lowered.module.headers.modules.len(), 1);
    let span = lowered.module.block_span(
        lowered
            .module
            .function_body(lowered.module.headers.functions[0].id)
            .unwrap(),
    );
    assert_eq!(&source.text()[span.start..span.end].trim(), &"{}");
}

#[test]
fn local_function_rows_preserve_owners_and_module_membership() {
    let lowered = common::lower_ok(include_str!(
        "../../tests/fixtures/lower/local_function_owners.kgr"
    ));
    let functions = &lowered.module.headers.functions;
    assert_eq!(
        functions
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        [
            "outer", "first", "first", "last", "method", "child", "after"
        ]
    );
    for (index, function) in functions.iter().enumerate() {
        assert_eq!(function.id.index(), index);
        let owner = BodyOwner::Function(function.id);
        let Some(BodyRoot::Block(body)) = lowered.module.nodes.body_root(owner) else {
            panic!("script function with a block root");
        };
        assert_eq!(body.owner(), HirOwner::Body(owner));
        for param in &function.params {
            assert_eq!(param.id.owner(), body.owner());
            assert_eq!(param.ty.owner(), HirOwner::Declaration);
        }
        if let Some(result) = function.return_type {
            assert_eq!(result.owner(), HirOwner::Declaration);
        }
        let site = lowered.module.item_site(Item::Function(function.id));
        let name = site.name.unwrap();
        assert_eq!(&lowered.source.text()[name.start..name.end], function.name);
        let declaration = site.full;
        let body_span = lowered.module.block_span(body);
        assert!(declaration.start <= body_span.start && declaration.end >= body_span.end);
        if let FunctionKind::Local { block } = function.kind {
            assert!(
                !lowered
                    .module
                    .headers
                    .items
                    .contains(&Item::Function(function.id))
            );
            assert!(lowered.module.block(block).statements().any(|stmt|
                matches!(lowered.module.stmt(stmt).kind, StmtKind::Function(id) if id == function.id)));
        }
    }
    assert_eq!(
        lowered
            .module
            .headers
            .attributes
            .iter()
            .map(|fact| fact.target)
            .collect::<Vec<_>>(),
        [
            AttributeTarget::Item(Item::Function(functions[1].id)),
            AttributeTarget::Item(Item::Function(functions[2].id)),
            AttributeTarget::Item(Item::Function(functions[5].id)),
        ]
    );
    for fact in &lowered.module.headers.attributes {
        let AttributeTarget::Item(Item::Function(id)) = fact.target else {
            panic!("function target expected")
        };
        assert!(matches!(
            functions[id.index()].kind,
            FunctionKind::Local { .. }
        ));
        assert_eq!(
            lowered.module.attribute_target_span(fact.target),
            lowered.module.item_site(Item::Function(id)).full
        );
    }
    let first = &functions[1];
    let [generic] = first.generic_params.as_slice() else {
        panic!("one local generic binder expected");
    };
    let parameter = lowered.module.headers.generic_parameter(*generic);
    assert_eq!(parameter.name, "U");
    assert_eq!(first.bounds[0].target_ref.owner(), HirOwner::Declaration);
    for bound in [&parameter.bounds[0], &first.bounds[0].traits[0]] {
        assert_eq!(bound.ty.owner(), HirOwner::Declaration);
        let TypeKind::Generic { arguments, .. } = &lowered.module.type_ref(bound.ty).kind else {
            panic!("applied trait bound expected");
        };
        assert_eq!(
            arguments.positional().next().unwrap().owner(),
            HirOwner::Declaration
        );
    }
    assert!(functions[2].generic_params.is_empty());
    assert_eq!(
        lowered.module.headers.impls[0].methods[0].function,
        functions[4].id
    );
}
