use crate::test_support as support;

use crate::{
    error::PackageError,
    filesystem::FilesystemSources,
    modules::{
        ModuleDiscovery, ModuleLimits, ModuleOutline, ModuleTree, SourceInput, SourceText,
        VirtualSources,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{MAX_IDENTITY_PATH_BYTES, ModuleIdentityError},
};
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};
use kagari_syntax::parser::{Parse, ParseOptions, parse};
use rstest::rstest;
use std::{fs, num::NonZeroUsize, sync::Arc};
use support::{link_directory, scratch};

// One helper must still serve the earlier subtree after a later read panics.
#[test]
#[should_panic(expected = "failed sibling read")]
fn pending_sibling_panic_does_not_strand_a_nested_reader() {
    struct Reader;

    impl SourceInput for Reader {
        fn concurrent(&self) -> Option<(&(dyn SourceInput + Sync), NonZeroUsize)> {
            Some((self, NonZeroUsize::new(2).unwrap()))
        }

        fn read(
            &self,
            path: &str,
            _: usize,
            _: &CancellationToken,
        ) -> Result<Option<SourceText>, PackageError> {
            if path == "bad.kgr" {
                panic!("failed sibling read");
            }
            Ok((path == "lib.kgr").then(|| SourceText {
                key: path.to_owned(),
                origin: path.to_owned(),
                text: format!(
                    "mod a {{ {} }} mod bad; {}",
                    (0..8).map(|i| format!("mod c{i};")).collect::<String>(),
                    (0..6).map(|i| format!("mod b{i};")).collect::<String>()
                )
                .into(),
            }))
        }
    }

    let _ = ModuleDiscovery::load(
        &Reader,
        "lib.kgr",
        ModuleLimits::default(),
        &CancellationToken::default(),
    );
}

#[test]
fn inactive_modules_are_skipped_before_parallel_reads() {
    struct Reader {
        input: VirtualSources,
        previous: Option<ModuleOutline>,
    }

    impl SourceInput for Reader {
        fn concurrent(&self) -> Option<(&(dyn SourceInput + Sync), NonZeroUsize)> {
            Some((self, NonZeroUsize::new(2).unwrap()))
        }

        fn previous_outline(&self, path: &str) -> Option<&ModuleOutline> {
            self.previous.as_ref().filter(|_| path == "lib.kgr")
        }

        fn read(
            &self,
            path: &str,
            limit: usize,
            cancel: &CancellationToken,
        ) -> Result<Option<SourceText>, PackageError> {
            if self.previous.is_none() {
                assert_eq!(path, "lib.kgr", "inactive child probe");
            }
            self.input.read(path, limit, cancel)
        }
    }
    let cancel = CancellationToken::default();
    let mut text = (0..8)
        .map(|n| format!("mod m{n} {{}}\n"))
        .collect::<String>();
    text.push_str("#[cfg(test)] mod fixtures; #[cfg(test)] mod tests { mod helper; }");
    let mut reader = Reader {
        input: support::sources(&[
            ("lib.kgr", &text),
            ("fixtures.kgr", ""),
            ("fixtures/mod.kgr", ""),
        ]),
        previous: None,
    };
    let normal =
        ModuleDiscovery::load(&reader, "lib.kgr", ModuleLimits::default(), &cancel).unwrap();
    assert!(normal.is_complete());
    assert_eq!(normal.logical_module_count(), 9);
    reader.previous = Some(normal.outlines()["lib.kgr"].clone());
    let all = ModuleDiscovery::load_authored(&reader, "lib.kgr", ModuleLimits::default(), &cancel)
        .unwrap();
    let [ambiguous, missing] = all.errors() else {
        panic!("{all:?}")
    };
    assert!(ambiguous.to_string().contains("ambiguous module fixtures"));
    assert!(missing.to_string().contains("missing module helper"));
}

#[test]
fn declared_module_tree_retains_physical_bindings_and_counts_inline_modules() {
    let input = support::sources(&[
        (
            "src/lib.kgr",
            "pub mod api { mod details; } mod storage; fn main() {}",
        ),
        ("src/api/details.kgr", "mod leaf;"),
        ("src/api/details/leaf/mod.kgr", "fn helper() {}"),
        ("src/storage/mod.kgr", "mod child;"),
        ("src/storage/child.kgr", "fn helper() {}"),
        ("src/unused.kgr", "not valid syntax"),
    ]);
    let discovery = ModuleDiscovery::load(
        &input,
        "src/lib.kgr",
        ModuleLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(discovery.logical_module_count(), 6);
    let tree = discovery.into_complete().unwrap();
    assert_eq!(tree.modules.len(), 5);
    assert_eq!(tree.files.len(), 5);
    assert_eq!(tree.modules[&Vec::<String>::new()].file, "src/lib.kgr");
    assert!(!tree.modules.contains_key(["api".to_owned()].as_slice()));
    assert_eq!(
        tree.modules[&vec!["api".into(), "details".into(), "leaf".into()]].file,
        "src/api/details/leaf/mod.kgr"
    );
}

#[rstest]
#[case::ambiguous(
    &[("lib.kgr", "mod child;"), ("child.kgr", ""), ("child/mod.kgr", "")],
    "ambiguous module child"
)]
#[case::duplicate(&[("lib.kgr", "mod child {} mod child {}")], "duplicate module child")]
#[case::duplicate_inline_and_external(
    &[("lib.kgr", "mod child {} mod child;"), ("child.kgr", "")],
    "duplicate module child"
)]
#[case::missing(&[("lib.kgr", "mod child;")], "missing module child")]
#[case::invalid_syntax(&[("lib.kgr", "fn broken(")], "lib.kgr")]
fn module_discovery_rejections(#[case] files: &[(&str, &str)], #[case] expected: &str) {
    let cancel = CancellationToken::default();
    let error = ModuleTree::load(
        &support::sources(files),
        "lib.kgr",
        ModuleLimits::default(),
        &cancel,
    )
    .unwrap_err();
    assert!(error.to_string().contains(expected), "{error}");
}

#[test]
fn input_paths_limits_and_cancellation_are_enforced_before_publication() {
    let cancel = CancellationToken::default();
    for name in [
        "../outside.kgr",
        "/absolute.kgr",
        "C:/absolute.kgr",
        "folder\\file.kgr",
    ] {
        assert!(VirtualSources::new([(name.into(), Arc::from(""))], &cancel).is_err());
    }
    assert!(
        VirtualSources::new(
            [
                ("a/../lib.kgr".into(), Arc::from("")),
                ("lib.kgr".into(), Arc::from("")),
            ],
            &cancel
        )
        .is_err()
    );
    let input = support::sources(&[("lib.kgr", "mod child {}")]);
    let limits = ModuleLimits { max_file_bytes: 1 };
    assert!(
        ModuleTree::load(&input, "lib.kgr", limits, &cancel)
            .unwrap_err()
            .to_string()
            .contains("limit")
    );
    cancel.cancel();
    assert!(matches!(
        ModuleTree::load(&input, "lib.kgr", ModuleLimits::default(), &cancel),
        Err(PackageError::Cancelled)
    ));
}

struct Reacquired {
    current: VirtualSources,
    previous: Parse,
    outline: Option<ModuleOutline>,
}

impl SourceInput for Reacquired {
    fn previous_outline(&self, path: &str) -> Option<&ModuleOutline> {
        self.outline.as_ref().filter(|_| path == "lib.kgr")
    }

    fn previous_parse(&self, origin: &str) -> Option<&Parse> {
        (origin == "lib.kgr").then_some(&self.previous)
    }

    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        self.current.read(path, max_bytes, cancel)
    }
}

#[test]
fn reacquisition_cannot_inherit_relaxed_parser_limits_or_old_children() {
    let cancel = CancellationToken::default();
    let mut options = ParseOptions::default();
    let limit = options.limits.max_tree_depth;
    options.limits.max_tree_depth *= 2;
    let text = format!("fn f() {{ {}1 }}", "1 + ".repeat(limit));
    let file = SourceFile::new("lib.kgr", text.as_str());
    let previous = parse(&file, options, &cancel).unwrap();
    assert!(previous.diagnostics().is_empty());
    let mut tree = Reacquired {
        current: support::sources(&[("lib.kgr", &text)]),
        previous,
        outline: None,
    };
    let load = |tree: &Reacquired| {
        ModuleDiscovery::load(tree, "lib.kgr", ModuleLimits::default(), &cancel).unwrap()
    };
    let rejected = load(&tree);
    assert_eq!(
        rejected.diagnostics()[0].1[0].kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "syntax tree depth",
            limit
        }
    );
    // A recovered empty outline does not prove syntax success.
    tree.outline = Some(rejected.outlines()["lib.kgr"].clone());
    assert_eq!(load(&tree).diagnostics()[0].1, rejected.diagnostics()[0].1);
    let old = SourceFile::new("lib.kgr", "mod prev;");
    tree.previous = parse(&old, ParseOptions::default(), &cancel).unwrap();
    tree.current = support::sources(&[("lib.kgr", "mod prev;"), ("prev.kgr", "")]);
    tree.outline = Some(load(&tree).outlines()["lib.kgr"].clone());
    // A matching parent never certifies its children or negative lookups.
    tree.current = support::sources(&[
        ("lib.kgr", "mod prev;"),
        ("prev.kgr", ""),
        ("prev/mod.kgr", ""),
    ]);
    assert!(
        load(&tree).errors()[0]
            .to_string()
            .contains("ambiguous module prev")
    );
    tree.current = support::sources(&[("lib.kgr", "mod next;"), ("next.kgr", "")]);
    let accepted = load(&tree).into_complete().unwrap();
    assert_eq!(accepted.modules[&vec!["next".into()]].file, "next.kgr");
}

#[test]
fn inline_owner_byte_overflow_fails_discovery_before_child_file_lookup() {
    let parent = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    let text = format!("mod {parent} {{ mod y; }}");
    let root = scratch();
    fs::write(root.join("lib.kgr"), &text).unwrap();
    let input = FilesystemSources::new(&root).unwrap();
    let expected_origin = input.canonical_path("lib.kgr").unwrap().unwrap();
    let error = ModuleTree::load(
        &input,
        "lib.kgr",
        ModuleLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap_err();
    let PackageError::Input {
        origin,
        range,
        message,
    } = error
    else {
        panic!("expected a package input error");
    };
    assert_eq!(origin, expected_origin.to_str().unwrap());
    assert_eq!(&text[range.unwrap()], "y");
    assert_eq!(message, ModuleIdentityError::PathByteLimit.to_string());
}

#[test]
fn filesystem_and_unattributed_virtual_inputs_discover_the_same_module_tree() {
    let cancel = CancellationToken::default();
    let files = [
        ("src/lib.kgr", "mod data;"),
        ("src/data.kgr", "pub fn count() -> i32 { 1 }"),
    ];
    let input = VirtualSources::new(
        files.map(|(name, text)| (name.into(), Arc::from(text))),
        &cancel,
    )
    .unwrap();
    let virtual_tree =
        ModuleTree::load(&input, "src/lib.kgr", ModuleLimits::default(), &cancel).unwrap();
    let root = scratch();
    fs::create_dir_all(root.join("src")).unwrap();
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }
    let mut provider = FilesystemSources::new(&root).unwrap();
    let disk =
        ModuleTree::load(&provider, "src/lib.kgr", ModuleLimits::default(), &cancel).unwrap();
    assert_eq!(virtual_tree.modules, disk.modules);
    for (name, source) in &virtual_tree.files {
        assert_eq!(source.text, disk.files[name].text);
    }
    // An earlier missing grandchild must precede later sibling failures,
    // independent of read completion order. Bad syntax still hides children.
    fs::write(
        root.join("src/lib.kgr"),
        (0..16)
            .map(|n| format!("mod sibling{n};\n"))
            .collect::<String>(),
    )
    .unwrap();
    fs::write(root.join("src/sibling0.kgr"), "mod first;").unwrap();
    fs::write(root.join("src/sibling2.kgr"), "mod hidden; fn bad(").unwrap();
    let capture = |reader: &FilesystemSources| {
        ModuleDiscovery::load(reader, "src/lib.kgr", ModuleLimits::default(), &cancel).unwrap()
    };
    let serial = capture(&provider);
    provider.set_jobs(NonZeroUsize::new(4).unwrap());
    let parallel = capture(&provider);
    assert_eq!(parallel.errors().len(), 15);
    assert!(
        parallel.errors()[0]
            .to_string()
            .contains("missing module first")
    );
    assert_eq!(parallel.diagnostics().len(), 1);
    assert_eq!(
        parallel
            .errors()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        serial
            .errors()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    );
    provider.collect_parses();
    fs::write(root.join("src/lib.kgr"), "mod data;\n".repeat(12)).unwrap();
    let repeated = capture(&provider);
    assert_eq!(repeated.errors().len(), 11);
    assert!(
        repeated
            .errors()
            .iter()
            .all(|e| e.to_string().contains("duplicate module data"))
    );
    assert_eq!(provider.take_parses().len(), 2);
    assert!(provider.canonical_path("../outside").is_err());
    assert!(
        ModuleTree::load(
            &provider,
            "src/lib.kgr",
            ModuleLimits { max_file_bytes: 1 },
            &cancel
        )
        .unwrap_err()
        .to_string()
        .contains("limit")
    );
}

#[test]
fn filesystem_rejects_escaped_links_and_duplicate_physical_module_sources() {
    let root = scratch();
    let outside = scratch();
    fs::create_dir(root.join("shared")).unwrap();
    fs::write(root.join("shared/mod.kgr"), "").unwrap();
    fs::write(outside.join("mod.kgr"), "").unwrap();
    link_directory(&outside, &root.join("escape")).unwrap();
    let provider = FilesystemSources::new(&root).unwrap();
    assert!(
        provider
            .canonical_path("escape/mod.kgr")
            .unwrap_err()
            .to_string()
            .contains("escapes")
    );
    link_directory(&root.join("shared"), &root.join("one")).unwrap();
    link_directory(&root.join("shared"), &root.join("two")).unwrap();
    fs::write(root.join("lib.kgr"), "mod one; mod two;").unwrap();
    let error = ModuleTree::load(
        &provider,
        "lib.kgr",
        ModuleLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("source already assigned"),
        "{error}"
    );
}

#[test]
fn recovery_retains_invalid_text_and_independent_siblings_without_complete_evidence() {
    let input = support::sources(&[
        (
            "lib.kgr",
            "mod broken; mod absent; mod healthy; mod inline_child {}",
        ),
        ("broken.kgr", "mod hidden; fn broken("),
        ("broken/hidden.kgr", "fn hidden() {}"),
        ("healthy.kgr", "mod leaf;"),
        ("healthy/leaf.kgr", "fn leaf() {}"),
    ]);
    let discovery = ModuleDiscovery::load(
        &input,
        "lib.kgr",
        ModuleLimits::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(!discovery.is_complete());
    assert_eq!(discovery.modules().len(), 4);
    assert_eq!(discovery.logical_module_count(), 5);
    assert_eq!(
        discovery.files()["broken.kgr"].text.as_ref(),
        "mod hidden; fn broken("
    );
    assert!(discovery.files().contains_key("healthy/leaf.kgr"));
    assert!(!discovery.files().contains_key("broken/hidden.kgr"));
    assert!(!discovery.diagnostics()[0].1.is_empty());
    assert!(
        discovery
            .errors()
            .iter()
            .any(|error| error.to_string().contains("missing module absent"))
    );
    assert!(discovery.into_complete().is_err());
}
