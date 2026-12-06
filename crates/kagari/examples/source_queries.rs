//! Run with `cargo run -p kagari --example source_queries --features stdlib`.

use kagari_analyzer::AnalyzerQueries;
use kagari_hir::hir::{ids::BodyOwner, nodes::BodyRoot};
use kagari_sema::declarations::DeclarationId;
use kagari_types::{
    names::NameNamespace,
    ty::{Ty, TyKind},
};
use std::error::Error;
use {
    kagari_base::identity::ModuleIdentity,
    kagari_source::{
        diagnostic::DiagnosticKind, line_index::PositionEncoding, source_database::SourceLayer,
    },
};
use {kagari_sema::typeck::const_budget::ConstLimits, kagari_syntax::parser::ParseLimits};

use kagari::engine::KagariEngine;

fn main() -> Result<(), Box<dyn Error>> {
    let cancel = Default::default();
    let mut builder = KagariEngine::builder().unwrap();
    builder.install_standard_library(None, &cancel).unwrap();
    let engine = builder.build().unwrap();
    // Bound parser recovery for incomplete editor input. A limit error prevents
    // compilation while retaining the parsed prefix for navigation.
    engine.set_parse_limits(ParseLimits {
        max_diagnostics: 64,
        max_nesting: 32,
        max_tree_depth: 96,
    });
    engine.set_const_limits(ConstLimits {
        max_steps: 10_000,
        max_depth: 32,
    });
    let source_name = "editor://game/main.kgr";
    engine.bind_module(source_name, ModuleIdentity::new("game", ["main"]).unwrap())?;
    // An erroneous neighbor does not prevent navigation in the correct function.
    let text = "struct Point { var x: i32 }\r\nfn bad() { missing() }\r\nfn good(value: i32) -> i32 { val answer = value + 1; answer }\r\nfn read(p: Point) -> i32 { p.x }\r\ntrait Show { fn show(self) -> i32; }\r\nfn inspect<T: Show>(value: T) -> i32 { value.show() }\r\nenum Mode { Ready, Running(Point, [String]) }\r\nfn mode(p: Point) -> Mode { Mode::Running(p, [\"active\"]) }";
    // Invalid array indices retain the known element type for editor recovery.
    let text = &format!(
        "{text}\r\nimpl Show for Point {{ fn show(self) -> i32 {{ self.x }} }}\r\nfn broken_target(p: Point) {{ missing[p.x] = 1; p.x = 2; }}\r\nfn readonly_target(p: Point) {{ p = Point {{ x: 2 }}; }}\r\nfn broken_index(items: [Point]) {{ items[true].x; items[true].x = 1; }}"
    );
    let file = engine.set_source(source_name, text.into(), SourceLayer::Overlay)?;
    let source = engine.prepare_session_snapshot(&cancel)?;
    // Declaration discovery does not resolve bodies or evaluate constants.
    let headers = engine.declarations(source.clone(), &cancel)?;
    let header = headers.module(file).expect("source declarations");
    assert!(
        header
            .signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty()
    );
    let variant = headers
        .queries()
        .declared_member_at(header, text.find("Ready").expect("variant declaration"))
        .expect("variant source identity");
    println!("variant {} -> {:?}", variant.name, variant.id);
    println!(
        "{} named declarations before body analysis",
        header.declarations().iter().count()
    );
    println!(
        "module name lookup: {:?}",
        header.names().items.lookup("Point", NameNamespace::Type)
    );
    let signatures = &headers;
    let signature = signatures.module(file).expect("source signatures");
    assert!(signature.signature_diagnostics(&cancel)?.is_empty());
    let inspect = signature
        .signatures(&cancel)?
        .functions()
        .iter()
        .find(|f| f.name == "inspect")
        .expect("generic signature");
    println!(
        "checked generic bounds before body analysis: {:?}",
        inspect.bounds
    );
    assert_eq!(
        inspect.bounds[&inspect.generic_params[0].as_type()].len(),
        1
    );
    let payload_point = text.find("Running(Point").expect("payload") + "Running(".len();
    assert_eq!(
        signatures
            .queries()
            .signature_definition_at(signature, payload_point, &cancel)?
            .expect("checked signature target")
            .name,
        "Point"
    );
    println!(
        "enum payload type before body analysis: {:?}",
        signatures
            .queries()
            .signature_type_at(signature, payload_point, &cancel)?
    );
    println!(
        "{} function signatures before body analysis",
        signature.signatures(&cancel)?.functions().len()
    );
    let good = header
        .declarations()
        .iter()
        .find(|d| d.name == "good")
        .expect("good declaration");
    let DeclarationId::Definition(good) = &good.id else {
        panic!("function has a definition identity");
    };
    let body = signature.body(good, &cancel)?.expect("function body");
    assert!(matches!(body.body_owner(), BodyOwner::Function(_)));
    assert!(matches!(body.root(), BodyRoot::Block(_)));
    assert!(body.diagnostics().is_empty());
    println!(
        "queried one body: {:?}",
        headers
            .queries()
            .body_type_at(&body, text.rfind("answer }").expect("reference"))
    );
    let snapshot = engine.analyze(source, &cancel)?;
    let analysis = snapshot.module(file).expect("source belongs to snapshot");
    let queries = snapshot
        .queries()
        .module(file, &cancel)?
        .expect("source queries");
    assert_eq!(
        queries.definition_at(payload_point),
        signatures
            .queries()
            .signature_definition_at(signature, payload_point, &cancel)?
    );
    let good_name = text.find("fn good").expect("function declaration") + "fn ".len();
    assert_eq!(
        queries
            .definition_at(good_name)
            .expect("declaration site")
            .id,
        kagari_sema::declarations::DeclarationId::Definition(good.clone())
    );
    assert!(queries.definition_at(good_name - "fn ".len()).is_none());
    let local_name = text.find("val answer").expect("local declaration") + "val ".len();
    assert_eq!(
        queries.definition_at(local_name).expect("local site").name,
        "answer"
    );
    let write_start = text.find("p.x = 2").expect("field write");
    assert_eq!(
        queries.definition_at(write_start).expect("receiver").name,
        "p"
    );
    assert!(queries.definition_at(write_start + 1).is_none());
    assert_eq!(
        queries.definition_at(write_start + 2).expect("member").name,
        "x"
    );
    let write_member = write_start + 2;
    assert!(
        queries.member_receiver_type(write_member).is_some(),
        "field write receiver"
    );
    let broken_index = text.find("items[true].x").expect("invalid index") + "items[true].".len();
    assert_eq!(
        queries
            .definition_at(broken_index)
            .expect("known array element field")
            .name,
        "x"
    );
    assert!(queries.member_receiver_type(broken_index).is_some());
    let indexed_write =
        text.find("items[true].x =").expect("invalid indexed write") + "items[true].".len();
    assert_eq!(
        queries
            .definition_at(indexed_write)
            .expect("indexed write field")
            .name,
        "x"
    );
    assert!(queries.member_receiver_type(indexed_write).is_some());
    assert_eq!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .filter(|diagnostic| matches!(
                diagnostic.kind,
                DiagnosticKind::InvalidIndexTarget { .. }
            ))
            .count(),
        2,
        "one diagnostic per invalid read/write index"
    );
    let readonly = text.find("p = Point").expect("readonly assignment");
    assert!(
        queries.type_at(readonly).is_some(),
        "known type survives write rejection"
    );
    let initializer_field =
        text.find("Point { x: 2").expect("struct initializer") + "Point { ".len();
    assert_eq!(
        queries
            .definition_at(initializer_field)
            .expect("checked initializer field")
            .name,
        "x"
    );
    let index_member = text.find("missing[p.x]").expect("broken assignment") + "missing[p.".len();
    assert_eq!(
        queries
            .definition_at(index_member)
            .expect("independent index member")
            .name,
        "x"
    );
    assert!(queries.type_at(index_member).is_some());

    let constructor_start = text.find("Mode::Running").expect("constructor reference");
    assert_eq!(
        queries
            .definition_at(constructor_start)
            .expect("enum owner")
            .name,
        "Mode"
    );
    assert!(
        queries
            .definition_at(constructor_start + "Mode".len())
            .is_none()
    );
    let constructor = queries
        .definition_at(constructor_start + "Mode::".len())
        .expect("resolved variant target");
    println!("constructor {} -> {:?}", constructor.name, constructor.id);
    assert!(std::ptr::eq(
        analysis.signatures(&cancel)?,
        analysis.analyze(&cancel)?.facts().signatures.facts(),
    ));
    let offset = text.rfind("answer }").expect("reference offset");
    let target = queries.definition_at(offset).expect("resolved local");
    let position = analysis
        .source()
        .position(
            target
                .source_location()
                .expect("source-backed local declaration")
                .range
                .start,
            PositionEncoding::Utf16,
        )
        .expect("source position");
    println!(
        "{}:{}:{} -> {} ({:?})",
        source_name,
        position.line + 1,
        position.character + 1,
        target.name,
        target.id
    );
    for binding in queries.visible_bindings(offset) {
        println!("{}: {:?}", binding.declaration.name, binding.ty);
    }
    let field = queries
        .definition_at(text.rfind("p.x").expect("field access") + 2)
        .expect("resolved field");
    println!("field {} -> {:?}", field.name, field.id);
    let annotation = text.find("p: Point").expect("type annotation") + 3;
    let point_type = queries
        .definition_at(annotation)
        .expect("resolved annotation");
    println!("type {} -> {:?}", point_type.name, point_type.id);
    let nominal = queries.type_at(annotation).expect("nominal type fact");
    let TyKind::Struct(definition) = nominal.kind() else {
        panic!("Point has a struct identity");
    };
    assert_eq!(
        point_type.id,
        DeclarationId::Definition(definition.declaration.clone())
    );
    assert!(definition.arguments.is_empty());
    println!("nominal type -> {nominal:?}");
    let constraint = queries
        .definition_at(text.find("T: Show").expect("trait bound") + 3)
        .expect("resolved trait constraint");
    println!("constraint {} -> {:?}", constraint.name, constraint.id);
    let method = queries
        .definition_at(text.find("value.show()").expect("generic method call") + "value.".len())
        .expect("nominal trait method target");
    println!("trait method {} -> {:?}", method.name, method.id);
    let DeclarationId::Definition(method_id) = &method.id else {
        unreachable!("nominal method");
    };
    let contract = analysis
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .aggregates
        .trait_method(method_id)
        .expect("shared checked method contract");
    assert_eq!(&contract.declaration, method);
    println!(
        "checked method parameters: {:?}; result: {:?}",
        contract.params, contract.return_type
    );
    let implementation = queries
        .definition_at(text.find("impl Show").expect("impl header") + 5)
        .expect("checked impl trait target");
    assert_eq!(implementation.id, constraint.id);
    println!(
        "impl trait {} -> {:?}",
        implementation.name, implementation.id
    );

    engine.set_source(
        source_name,
        text.replace("value + 1", "value + 2"),
        SourceLayer::Overlay,
    )?;
    let edited = engine.analyze(engine.prepare_session_snapshot(&cancel)?, &cancel)?;
    assert!(edited.declaration(&target.id).is_none());
    let old_facts = analysis.analyze(&Default::default()).unwrap().facts();
    let old_expr = old_facts
        .lowered
        .module
        .nodes
        .expressions()
        .find(|(id, _)| old_facts.typed.type_table().expr_type(*id).is_some())
        .expect("typed expression")
        .0;
    let new_facts = edited
        .module(file)
        .expect("edited source")
        .analyze(&Default::default())
        .unwrap()
        .facts();
    assert_ne!(old_expr.arena(), new_facts.lowered.module.nodes.arena());
    assert!(new_facts.typed.type_table().expr_type(old_expr).is_none());
    assert!(edited.declaration(&field.id).is_some());
    assert_eq!(snapshot.declaration(&target.id), Some(target));
    println!("local bindings belong to their own analysis; the old snapshot remains queryable");
    engine.set_source(
        source_name,
        format!("{text}\r\nenum Point {{ Origin }}"),
        SourceLayer::Overlay,
    )?;
    let ambiguous = engine.analyze(engine.prepare_session_snapshot(&cancel)?, &cancel)?;
    let ambiguous_file = ambiguous.module(file).expect("edited source");
    let ambiguous_queries = ambiguous
        .queries()
        .module(file, &cancel)?
        .expect("edited source queries");
    assert!(
        ambiguous_file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| d.kind.code() == "KG_RESOLVE_DUPLICATE_DECLARATION")
    );
    assert!(ambiguous_queries.definition_at(annotation).is_none());
    assert!(ambiguous_queries.definition_at(offset).is_some());
    assert_eq!(queries.definition_at(annotation), Some(point_type));
    println!(
        "type collision has no selected declaration; the good function and old snapshot remain queryable"
    );
    let applied_text = format!("{text}\r\nfn applied<T>(value: T<>) {{}}");
    engine.set_source(source_name, applied_text.clone(), SourceLayer::Overlay)?;
    let applied = engine.analyze(engine.prepare_session_snapshot(&cancel)?, &cancel)?;
    let applied_queries = applied
        .queries()
        .module(file, &cancel)?
        .expect("edited source queries");
    let application = applied_text.find("T<>").expect("empty type application");
    assert_eq!(applied_queries.type_at(application), Some(Ty::error()));
    assert_eq!(
        applied_queries
            .definition_at(application)
            .expect("known base binder")
            .name,
        "T"
    );
    assert!(applied_queries.definition_at(application + 1).is_none());
    assert_eq!(applied_queries.type_at(application + 1), Some(Ty::error()));
    println!("invalid type application retains its binder target for navigation");
    let bounded = format!(
        "use std::hash::{{Hash}};\n{text}\r\nstruct Key<T: Eq + Hash> {{ val value: T }}\r\nfn invalid_key(value: Key<f32>) {{}}"
    );
    engine.set_source(source_name, bounded, SourceLayer::Overlay)?;
    let source = engine.prepare_session_snapshot(&cancel)?;
    let bounded = engine.declarations(source, &cancel)?;
    let signature = bounded.module(file).expect("signature query");
    assert_eq!(signature.signature_diagnostics(&cancel)?.len(), 2);
    for (diagnostic, expected_trait) in signature
        .signature_diagnostics(&cancel)?
        .iter()
        .zip(["Eq", "Hash"])
    {
        let DiagnosticKind::GenericBoundNotSatisfied {
            type_name,
            trait_name,
        } = &diagnostic.kind
        else {
            panic!("expected unsatisfied generic bound: {diagnostic:?}");
        };
        assert_eq!(type_name, "f32");
        assert_eq!(trait_name, expected_trait);
    }
    let good_body = signature.body(good, &cancel)?.expect("good body");
    assert!(good_body.diagnostics().is_empty());
    println!(
        "applied generic bounds are checked by signatures; the neighboring good body stays queryable"
    );

    let incomplete = "struct Damaged { val : i32, val intact: i32 } enum State { (i32), Ready }";
    engine.set_source(source_name, incomplete.into(), SourceLayer::Overlay)?;
    let headers = engine.declarations(engine.prepare_session_snapshot(&cancel)?, &cancel)?;
    let header = headers.module(file).expect("incomplete declarations");
    assert!(
        headers
            .queries()
            .declared_member_at(header, incomplete.find(": i32").unwrap())
            .is_none()
    );
    assert!(
        headers
            .queries()
            .declared_member_at(header, incomplete.find("(i32)").unwrap())
            .is_none()
    );
    assert_eq!(
        headers
            .queries()
            .declared_member_at(header, incomplete.find("intact").unwrap())
            .unwrap()
            .name,
        "intact"
    );
    println!("incomplete members retain neighboring declaration targets");
    Ok(())
}
