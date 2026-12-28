//! Bounded reproducible solver workloads; source preparation is timed separately.
use crate::{
    collections::HashSet,
    imports::scope::NameTable,
    imports::{
        DirectiveResolution, LocalName, ModuleGraph, NamespaceId, ResolvedTarget,
        bindings::LookupOutcome,
        catalog::{LookupContext, LookupResult},
        resolve::{ImportSeed, ResolutionInputs, resolve_imports},
        solver::{ImportSolveError, Observation, PendingGlobs},
        tests::{identity, insert},
    },
    lower::lower_module,
};
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::names::NameNamespace;
use std::{cell::RefCell, sync::Arc, time::Instant};

#[test]
fn glob_reexports_filter_aliased_members_by_requested_scope() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "origin",
        "pub(crate) fn local() {} pub fn shared() {}",
    );
    insert(
        &mut sources,
        "relay",
        "pub(crate) use pkg::origin::local as alias; pub use pkg::origin::shared;",
    );
    insert(&mut sources, "internal", "pub(crate) use pkg::relay::*;");
    insert(&mut sources, "external", "pub use pkg::relay::*;");
    let input = sources.snapshot();
    let lowered: Vec<_> = input.files().map(|file| lower_module(file)).collect();
    let graph = ModuleGraph::build(&lowered, &Default::default()).unwrap();
    let lookup = |module, name| {
        let facts = &graph.node(&identity(module)).unwrap().imports;
        assert!(facts.diagnostics.is_empty(), "{:?}", facts.diagnostics);
        facts.scope.lookup(name, NameNamespace::Value)
    };
    let local = lookup("origin", "local").unwrap().target().unwrap();
    let shared = lookup("origin", "shared").unwrap().target().unwrap();
    assert_eq!(lookup("internal", "alias").unwrap().target(), Some(local));
    assert_eq!(lookup("external", "alias"), None);
    assert_eq!(lookup("external", "shared").unwrap().target(), Some(shared));
}

#[test]
fn pending_glob_only_defers_weak_lookups_for_importers_that_can_see_it() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "left",
        "pub fn clash() {} pub fn fixed() {} pub fn solo() {}",
    );
    insert(&mut sources, "right", "pub fn clash() {}");
    let late = insert(&mut sources, "late", "pub use pkg::left::fixed;");
    let relay = insert(&mut sources, "relay", "pub use pkg::late::*;");
    let facade = insert(
        &mut sources,
        "facade",
        "pub use pkg::left::*; pub use pkg::right::*; pub use pkg::right::clash as fixed; use pkg::relay::*;",
    );
    let input = sources.snapshot();
    let lowered: Vec<_> = input.files().map(|file| lower_module(file)).collect();
    let module = |id| lowered.iter().find(|m| m.source.id() == id).unwrap();
    let cancel = CancellationToken::default();
    let graph = ModuleGraph::build(&lowered, &cancel).unwrap();
    let unit = |id| graph.catalog.unit_for_lowering(module(id)).unwrap();
    let ns = NamespaceId::Module(unit(facade));
    let mut draft = (*graph.catalog).clone();
    // Replay the two glob imports while late's named export is still reserved. A fully
    // solved snapshot cannot distinguish a deferred lookup from one retried later.
    let late_scope = &mut draft
        .namespaces
        .get_mut(&NamespaceId::Module(unit(late)))
        .unwrap()
        .names;
    Arc::make_mut(
        Arc::make_mut(late_scope)
            .entries
            .get_mut(&LocalName::new("fixed").unwrap())
            .unwrap(),
    )
    .values
    .strong[0]
        .resolution = LookupOutcome::Pending;
    let mut base = (*graph.catalog).clone();
    let mut pending_globs = PendingGlobs::default();
    // Both visited modules contain only imports. The relay has no known
    // member to copy yet, but its public glob can still supply new names.
    for id in [relay, facade] {
        let owner = unit(id);
        let ns = NamespaceId::Module(owner);
        base.namespaces.get_mut(&ns).unwrap().names = Arc::new(NameTable::for_unit(owner));
        let (facts, pending) = resolve_imports(
            module(id),
            &ResolutionInputs {
                seed: &ImportSeed::new(&base, &cancel).unwrap(),
                catalog: &draft,
                pending_globs: &pending_globs,
                cancel: &cancel,
                closed: &HashSet::default(),
                observations: &RefCell::default(),
            },
        )
        .unwrap();
        assert_eq!(
            facts.directives.last().unwrap().resolution,
            DirectiveResolution::Glob(LookupOutcome::Pending)
        );
        assert_eq!(pending.len(), 1);
        pending_globs.insert(ns, pending.into());
        draft.namespaces.get_mut(&ns).unwrap().names = facts.scope;
    }
    let observations = RefCell::default();
    let lookup = |importer, name| {
        draft
            .lookup_member(
                &LookupContext::draft(&unit(importer), &observations, &pending_globs),
                &ns,
                name,
                NameNamespace::Value,
                &cancel,
            )
            .unwrap()
    };
    assert_eq!(lookup(facade, "missing"), LookupResult::Unresolved);
    assert_eq!(lookup(late, "missing"), LookupResult::Missing);
    assert_eq!(lookup(facade, "solo"), LookupResult::Unresolved);
    assert!(matches!(lookup(late, "solo"), LookupResult::Found(_)));
    assert_eq!(lookup(facade, "clash"), LookupResult::Unresolved);
    assert!(matches!(lookup(late, "clash"), LookupResult::Ambiguous(_)));
    assert_eq!(
        lookup(facade, "fixed").hit().unwrap().target,
        *graph.imports_for(&unit(facade)).unwrap().directives[2]
            .resolution
            .target()
            .unwrap()
    );
}

#[test]
fn body_edits_relocate_aliases_and_invalidate_changed_lookup_inputs() {
    let mut db = SourceDatabase::default();
    let cancel = CancellationToken::default();
    let source = "pub enum Mode { Ready, Done } pub fn value() -> i32 { 1 } pub mod child; pub struct Token;";
    db.bind_module("mem://root", identity("api").parent().unwrap())
        .unwrap();
    db.set("mem://root", String::new(), SourceLayer::Base)
        .unwrap();
    let provider = insert(&mut db, "api", source);
    insert(&mut db, "api::child", "pub fn leaf() {}");
    insert(
        &mut db,
        "relay",
        "pub use pkg::api::value as alias; pub use pkg::api::Mode::Ready; pub use pkg::api::Token as Key; pub fn own() {}",
    );
    insert(&mut db, "client", "use pkg::relay::*;");
    let lower = |sources: &SourceDatabase| {
        sources
            .snapshot()
            .files()
            .map(|source| lower_module(source))
            .collect::<Vec<_>>()
    };
    insert(&mut db, "independent", "pub enum Other { A, B }");
    let initial = lower(&db);
    let graph = ModuleGraph::build(&initial, &cancel).unwrap();
    let edit = |db: &mut SourceDatabase, text: &str, old: &ModuleGraph| {
        db.set("mem://api", text.into(), SourceLayer::Overlay)
            .unwrap();
        let changed = lower_module(db.snapshot().files().find(|s| s.id() == provider).unwrap());
        let next = initial.iter().map(|module| {
            if module.source.id() == provider {
                &changed
            } else {
                module
            }
        });
        let graph = ModuleGraph::build_with_limits(
            next.map(|module| (module, None)),
            &Default::default(),
            &cancel,
            None,
            None,
            Some(&old.catalog),
        )
        .unwrap();
        let unit = graph.catalog.source_unit(&identity("api")).unwrap();
        assert_eq!(unit.file, provider);
        assert!(unit.matches(&changed, &graph.catalog));
        graph
    };
    let longer = source.replace("{ 1 }", "{ 1234 }");
    let revised = edit(&mut db, &longer, &graph);
    assert_eq!(revised.work.module_visits, 0);
    let lookup = |g: &ModuleGraph, module, name| {
        g.node(&identity(module))
            .unwrap()
            .imports
            .scope
            .lookup(name, NameNamespace::Value)
            .and_then(|hit| hit.target())
    };
    let changed = lower_module(db.snapshot().file(provider).unwrap());
    let old = initial
        .iter()
        .find(|module| module.source.id() == provider)
        .unwrap();
    let (direct, contract) = graph
        .rebind_functions([(old, &changed)], &cancel)
        .unwrap()
        .unwrap();
    assert!(contract.is_none());
    for revised in [&revised, &direct] {
        let parent = &revised.node(&identity("api")).unwrap().imports.scope;
        let binding = &parent.entry("child", NameNamespace::Type).unwrap().strong[0];
        let child = revised
            .catalog
            .source_unit(&identity("api::child"))
            .unwrap();
        assert_eq!(
            binding.resolution.target().copied(),
            Some(ResolvedTarget::Namespace(NamespaceId::Module(child)))
        );
        assert_eq!(binding.owner, *parent.source_unit().unwrap());
        let site = binding.location.unwrap();
        assert_eq!(changed.source.span(site.range), Some(site));
        assert_eq!(&longer[site.range.start..site.range.end], "pub mod child;");
        for name in ["independent", "api", "relay", "client"] {
            let before = &graph.node(&identity(name)).unwrap().imports;
            let after = &revised.node(&identity(name)).unwrap().imports;
            assert_eq!(Arc::ptr_eq(before, after), name == "independent");
            let old_unit = before.scope.source_unit().unwrap();
            assert_eq!(
                revised.catalog.module_for_unit(old_unit).is_some(),
                name != "api"
            );
            if matches!(name, "relay" | "client") {
                assert_eq!(
                    revised
                        .catalog
                        .lookup_name(&before.scope, "alias", NameNamespace::Value, &cancel)
                        .unwrap(),
                    LookupResult::StaleSource
                );
            }
            if name == "relay" {
                let own = LocalName::new("own").unwrap();
                assert!(Arc::ptr_eq(
                    &before.scope.entries[&own],
                    &after.scope.entries[&own]
                ));
            }
        }
        let target = lookup(revised, "api", "value").unwrap();
        assert_eq!(lookup(revised, "client", "alias"), Some(target));
        assert_ne!(lookup(&graph, "client", "alias"), Some(target));
        let ready = lookup(revised, "client", "Ready").unwrap();
        let ResolvedTarget::Source(variant) = ready else {
            panic!("expected an enum member")
        };
        assert!(revised.catalog.source_definition(&variant).is_some());
        assert!(graph.catalog.source_definition(&variant).is_none());
        let relay = &revised.node(&identity("relay")).unwrap().imports;
        let client = &revised.node(&identity("client")).unwrap().imports;
        let Some(ResolvedTarget::UnitConstructor(token)) = lookup(revised, "client", "Key") else {
            panic!("glob must retain the renamed constructor");
        };
        assert_eq!(Some(&token.unit), parent.source_unit());
        assert!(revised.catalog.source_definition(&token).is_some());
        assert!(graph.catalog.source_definition(&token).is_none());
        assert!(client.foreign_sources().any(|source| source == token));
        assert!(relay.directives[2].resolution.targets().copied().eq([
            ResolvedTarget::Source(token),
            ResolvedTarget::UnitConstructor(token),
        ]));
        let candidate = &client
            .scope
            .entry("alias", NameNamespace::Value)
            .unwrap()
            .globs[0];
        assert!(
            candidate
                .support
                .contains(&(relay.directives[0].id, NameNamespace::Value))
        );
        assert_eq!(candidate.location, client.directives[0].span);
    }
    let record = edit(&mut db, &longer.replace("Token;", "Token {}"), &revised);
    assert_eq!(lookup(&record, "client", "Key"), None);
    let client = &record.node(&identity("client")).unwrap().imports;
    assert!(matches!(
        client
            .scope
            .lookup("Key", NameNamespace::Type)
            .and_then(|hit| hit.target()),
        Some(ResolvedTarget::Source(_))
    ));
    // A new qualified path changes participation even with unchanged imports.
    let qualified = edit(
        &mut db,
        &longer.replace("1234", "pkg::relay::alias()"),
        &revised,
    );
    assert!(qualified.work.module_visits > 0);
    let restricted = edit(
        &mut db,
        &longer.replace("pub fn", "pub(crate) fn"),
        &revised,
    );
    assert!(restricted.work.module_visits > 0);
    assert!(matches!(
        restricted
            .node(&identity("relay"))
            .unwrap()
            .imports
            .diagnostics[0]
            .kind,
        DiagnosticKind::ImportNotPublic { .. }
    ));
    assert_eq!(lookup(&restricted, "client", "alias"), None);
}

#[test]
fn impl_order_reuses_imports_and_projects_methods_in_the_current_catalog() {
    let mut db = SourceDatabase::default();
    let cancel = CancellationToken::default();
    let api = insert(
        &mut db,
        "api",
        "pub struct Key {} impl Key { pub fn make() {} } impl Key { pub fn other() {} }",
    );
    insert(&mut db, "client", "use pkg::api::Key::make as create;");
    let modules = db
        .snapshot()
        .files()
        .map(|source| lower_module(source))
        .collect::<Vec<_>>();
    let original = ModuleGraph::build(&modules, &cancel).unwrap();
    let imports = &original.node(&identity("client")).unwrap().imports;
    let Some(ResolvedTarget::Source(method)) = imports
        .scope
        .lookup("create", NameNamespace::Value)
        .and_then(|hit| hit.target())
    else {
        panic!("expected the imported inherent method")
    };
    let rebuild = |prior: &ModuleGraph, order| {
        ModuleGraph::build_with_limits(
            modules.iter().map(|module| (module, None)),
            &Default::default(),
            &cancel,
            None,
            order,
            Some(&prior.catalog),
        )
    };
    let invalid = [(api, vec![1, 1])].into_iter().collect();
    assert!(matches!(
        rebuild(&original, Some(&invalid)),
        Err(ImportSolveError::Identity(
            DefinitionReferenceError::InvalidContract
        ))
    ));
    let orders = [(api, vec![1, 0])].into_iter().collect();
    let installed = rebuild(&original, Some(&orders)).unwrap();
    let fresh = rebuild(&installed, None).unwrap();
    assert_eq!(installed.work.module_visits, 0);
    assert_eq!(fresh.work.module_visits, 0);
    for (graph, occurrence) in [(&installed, 1), (&fresh, 0), (&original, 0)] {
        assert!(Arc::ptr_eq(
            imports,
            &graph.node(&identity("client")).unwrap().imports
        ));
        let id = graph.catalog.source_definition(&method).unwrap();
        assert_eq!(id.name(), Some("make"));
        assert_eq!(id.parent().unwrap().occurrence(), Some(occurrence));
    }
}

#[test]
fn added_value_reaches_negative_reads_and_glob_cycles_only() {
    let mut db = SourceDatabase::default();
    let cancel = CancellationToken::default();
    let source =
        "pub type Token = i32; pub enum State { On } pub fn stable() { val s = State::On; }";
    db.bind_module("mem://root", identity("api").parent().unwrap())
        .unwrap();
    db.set("mem://root", String::new(), SourceLayer::Base)
        .unwrap();
    let provider = insert(&mut db, "api", source);
    insert(&mut db, "named", "use pkg::api::Token;");
    insert(
        &mut db,
        "left",
        "pub use pkg::api::*; pub use pkg::right::*;",
    );
    insert(&mut db, "right", "pub use pkg::left::*;");
    insert(&mut db, "caller", "fn call() { pkg::api::Token(); }");
    insert(&mut db, "other", "use pkg::api::stable;");
    let initial = db
        .snapshot()
        .files()
        .map(|file| lower_module(file))
        .collect::<Vec<_>>();
    let old = ModuleGraph::build(&initial, &cancel).unwrap();
    for (_, node) in old.modules() {
        assert!(
            node.imports.diagnostics.is_empty(),
            "{:?}",
            node.imports.diagnostics
        );
    }
    db.set(
        "mem://api",
        format!("{source} pub fn Token() {{}}"),
        SourceLayer::Overlay,
    )
    .unwrap();
    let changed = lower_module(db.snapshot().files().find(|s| s.id() == provider).unwrap());
    let next = initial.iter().map(|m| {
        if m.source.id() == provider {
            &changed
        } else {
            m
        }
    });
    let new = ModuleGraph::build_with_limits(
        next.map(|module| (module, None)),
        &Default::default(),
        &cancel,
        None,
        None,
        Some(&old.catalog),
    )
    .unwrap();
    let value = |graph: &ModuleGraph, name| {
        graph
            .node(&identity(name))
            .unwrap()
            .imports
            .scope
            .lookup("Token", NameNamespace::Value)
            .and_then(|hit| hit.target())
    };
    let Some(ResolvedTarget::Source(added)) = value(&new, "api") else {
        panic!("missing added function")
    };
    for name in ["named", "left", "right"] {
        assert_eq!(value(&old, name), None);
        assert_eq!(value(&new, name), Some(ResolvedTarget::Source(added)));
    }
    assert!(
        new.node(&identity("caller"))
            .unwrap()
            .imports
            .foreign_sources()
            .any(|source| source == added)
    );
    let other = identity("other");
    assert!(Arc::ptr_eq(
        &new.node(&other).unwrap().imports.import_reads,
        &old.node(&other).unwrap().imports.import_reads
    ));
    assert_eq!(value(&new, "other"), None);
}

#[test]
fn failed_relative_imports_observe_access_to_successful_prefixes() {
    let mut sources = SourceDatabase::default();
    let tree = insert(&mut sources, "tree", "pub mod middle;");
    insert(&mut sources, "tree::middle", "pub mod leaf;");
    insert(&mut sources, "tree::virtual_parent::child", "");
    let child = insert(&mut sources, "gap::child", "");
    let leaf = insert(
        &mut sources,
        "tree::middle::leaf",
        "use super::super::super::super::missing; use pkg::gap::child::absent;",
    );
    let input = sources.snapshot();
    let lowered = input
        .files()
        .map(|source| lower_module(source))
        .collect::<Vec<_>>();
    let graph = ModuleGraph::build(lowered.iter(), &Default::default()).unwrap();
    let module = lowered
        .iter()
        .find(|module| module.source.id() == leaf)
        .unwrap();
    let parent = lowered
        .iter()
        .find(|module| module.source.id() == tree)
        .unwrap();
    let observations = RefCell::new(HashSet::default());
    let cancel = CancellationToken::default();
    let (facts, pending) = resolve_imports(
        module,
        &ResolutionInputs {
            seed: &ImportSeed::new(&graph.catalog, &cancel).unwrap(),
            catalog: &graph.catalog,
            pending_globs: &PendingGlobs::default(),
            cancel: &cancel,
            closed: &HashSet::default(),
            observations: &observations,
        },
    )
    .unwrap();
    assert_eq!(
        facts
            .diagnostics
            .iter()
            .map(|diagnostic| &diagnostic.kind)
            .collect::<Vec<_>>(),
        [
            &DiagnosticKind::UnknownName {
                name: "super::super::super::super::missing".into()
            },
            &DiagnosticKind::UnknownName {
                name: "pkg::gap::child::absent".into()
            }
        ],
    );
    assert!(pending.is_empty());
    assert!(
        facts
            .directives
            .iter()
            .all(|d| d.resolution.targets().next().is_none())
    );
    // A missing terminal still depends on all physical prefixes, even
    // when a source-less namespace separates two of them.
    let mut dependencies = Default::default();
    graph.catalog.path_dependencies(
        &graph.catalog.unit_for_lowering(module).unwrap(),
        &["super", "super", "virtual_parent", "child", "missing"],
        &mut dependencies,
    );
    assert_eq!(
        dependencies,
        [identity("tree"), identity("tree::virtual_parent::child")].into()
    );
    // The full underflowing lookup reads only InputUniverse. The shorter `super`
    // prefix must still watch the parent's access binding, even without editor hits.
    // The second terminal starts at the physical child. Its shorter
    // path to gap reads the virtual package root independently.
    let child = lowered.iter().find(|m| m.source.id() == child).unwrap();
    let root = identity("gap").parent().unwrap();
    assert_eq!(
        observations.into_inner(),
        [
            Observation::InputUniverse,
            Observation::Namespace(graph.catalog.installed_prefix(&root).unwrap()),
            Observation::Namespace(NamespaceId::Module(
                graph.catalog.unit_for_lowering(child).unwrap()
            )),
            Observation::Namespace(NamespaceId::Module(
                graph.catalog.unit_for_lowering(parent).unwrap()
            )),
        ]
        .into_iter()
        .collect::<HashSet<_>>()
    );
}

#[test]
#[ignore = "explicit import-solver measurement checkpoint"]
fn solver_workload_measurements() {
    for shape in [
        "named-chain",
        "glob-chain",
        "diamond",
        "seeded-cycle",
        "unrelated",
        "removal",
    ] {
        let mut sources = SourceDatabase::default();
        let count = 48;
        for index in 0..count {
            let text = match shape {
                "diamond" if index > 0 => {
                    format!("pub use pkg::m{}::*; pub use pkg::m0::*;", (index - 1) / 2)
                }
                "seeded-cycle" => format!(
                    "{} pub use pkg::m{}::*;",
                    if index == 0 { "pub fn value() {}" } else { "" },
                    (index + 1) % count
                ),
                _ if index == 0 => "pub fn value() {}".into(),
                "glob-chain" => format!("pub use pkg::m{}::*;", index - 1),
                _ => format!("pub use pkg::m{}::value;", index - 1),
            };
            insert(&mut sources, &format!("m{index}"), &text);
        }
        if shape == "unrelated" {
            for index in 0..96 {
                insert(&mut sources, &format!("idle{index}"), "pub fn idle() {}");
            }
        }
        if shape == "removal" {
            sources
                .set("mem://m0", "".into(), SourceLayer::Overlay)
                .unwrap();
        }
        let input = sources.snapshot();
        let prepare_start = Instant::now();
        let lowered = input
            .files()
            .map(|file| lower_module(file))
            .collect::<Vec<_>>();
        let prepare = prepare_start.elapsed();
        let solve_start = Instant::now();
        let graph = ModuleGraph::build(&lowered, &Default::default()).unwrap();
        let solve = solve_start.elapsed();
        if shape == "removal" {
            assert_eq!(
                graph
                    .modules()
                    .filter(|(_, node)| !node.imports.diagnostics.is_empty())
                    .count(),
                count - 1
            );
        } else {
            assert!(
                graph
                    .modules()
                    .all(|(_, node)| node.imports.diagnostics.is_empty()),
                "{shape}"
            );
        }
        eprintln!(
            "{shape}: modules={} prepare_us={} solve_us={} visits={} changed={} candidates={}",
            lowered.len(),
            prepare.as_micros(),
            solve.as_micros(),
            graph.work.module_visits,
            graph.work.changed_entries,
            graph.work.candidate_work
        );
    }
}
