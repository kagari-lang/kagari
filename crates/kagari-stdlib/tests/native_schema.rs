//! Derived records use ordinary source contracts and independently admitted products.

mod native_schema_callbacks;
mod native_schema_derive;
mod native_schema_serde;

use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
    sync::Arc,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program},
};
use kagari_core_source::include_foundation;
use kagari_derive::KagariValue;
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_runtime::{
    compact::{
        CompactProviders, ConversionLimits, Engine, HostPackage, InstallError, LinkError,
        NamedRecord, NativeFault, Parameter, Program, Record, RecordKind, RecordReader,
        RecordSchema, RecordWriter, RuntimeLimits, ValueRoot,
    },
    error::RuntimeErrorKind,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::ty::TyKind;

#[derive(Debug, Clone, PartialEq, KagariValue)]
struct Leaf {
    value: i32,
}

#[derive(Debug, Clone, PartialEq, KagariValue)]
struct Tree {
    leaf: NamedRecord<LeafSchema, Leaf>,
    children: Option<Box<NamedRecord<TreeSchema, Tree>>>,
}

#[derive(Debug, Clone, PartialEq, KagariValue)]
enum Choice {
    Empty,
    Leaf(NamedRecord<LeafSchema, Leaf>),
}

struct LeafSchema;

struct TreeSchema;

struct ChoiceSchema;

struct OtherLeafSchema;

impl RecordSchema for LeafSchema {
    fn declaration() -> DefinitionId {
        declaration("data", DefinitionKind::Struct, "Leaf")
    }
}

impl RecordSchema for TreeSchema {
    fn declaration() -> DefinitionId {
        declaration("data", DefinitionKind::Struct, "Tree")
    }
}

impl RecordSchema for ChoiceSchema {
    fn declaration() -> DefinitionId {
        declaration("data", DefinitionKind::Enum, "Choice")
    }
}

impl RecordSchema for OtherLeafSchema {
    fn declaration() -> DefinitionId {
        declaration("other", DefinitionKind::Struct, "Leaf")
    }
}

fn declaration(module: &str, kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(ModuleIdentity::new("game", [module]).unwrap())
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

fn product(
    module: &str,
    source: &str,
    script: &str,
    provider: Option<&ExecutableModule>,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let owner = provider.map_or_else(
        || ModuleIdentity::new("game", [module]).unwrap(),
        |provider| provider.identity.clone(),
    );
    let client = ModuleIdentity::root("schema-client");
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [(
                        owner.package().as_str().into(),
                        owner.package().clone(),
                    )]
                    .into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let script =
        Arc::new(SourceFile::new_in_module("memory://client.kgr", script, client).unwrap());
    let authored =
        Arc::new(SourceFile::new_in_module("memory://provider.kgr", source, owner).unwrap());
    let sources = SourceSnapshot::single_file(Arc::clone(&script))
        .include_files([authored], cancel)
        .unwrap()
        .with_packages(packages);
    let sources = include_foundation(sources, cancel).unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, cancel)
        .unwrap()
        .check_program(script.id(), cancel)
        .unwrap();
    let evidence = provider.map(|provider| (&provider.identity, provider));
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        evidence.as_slice(),
        cancel,
    )
    .unwrap();
    let mir = lower_program(&input, &Default::default()).unwrap();
    let valid =
        VerifiedCompactProgram::new(compact_emit::emit(&mir, cancel).unwrap(), cancel).unwrap();
    let packages = CompactArtifact::from_verified(valid, cancel)
        .unwrap()
        .to_packages(cancel)
        .unwrap();
    drop(checked);
    let (root, rest) = packages.split_first().unwrap();
    let dependencies: Vec<_> = rest.iter().map(|file| file.bytes.as_slice()).collect();
    let (product, source) =
        CompactArtifact::from_bytes_with_dependencies(&root.bytes, &dependencies, cancel)
            .unwrap()
            .into_parts();
    assert!(source.is_none());
    product
}

fn install(
    provider: Option<&ExecutableModule>,
    cancel: &CancellationToken,
    configure: impl FnOnce(&mut HostPackage<'_>) -> Result<(), InstallError>,
) -> Result<Engine, InstallError> {
    HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        provider.map_or(&[], slice::from_ref),
        cancel,
        configure,
    )
    .map(|(engine, ())| engine)
}

type TreeValue = NamedRecord<TreeSchema, Tree>;
type ChoiceValue = NamedRecord<ChoiceSchema, Choice>;

const DATA: &str = include_str!("fixtures/native/schema-tree-provider.kgr");
const CLIENT: &str = include_str!("fixtures/native/schema_tree.kgr");

fn program(cancel: &CancellationToken) -> Program {
    let engine = install(None, cancel, |package| {
        package.bind_derived_record::<TreeSchema, Tree>()
    })
    .unwrap();
    engine
        .link(product("data", DATA, CLIENT, None, cancel), cancel)
        .unwrap()
}

fn tree() -> TreeValue {
    NamedRecord::new(Tree {
        leaf: NamedRecord::new(Leaf { value: 42 }),
        children: Some(Box::new(NamedRecord::new(Tree {
            leaf: NamedRecord::new(Leaf { value: 7 }),
            children: None,
        }))),
    })
}

struct SelectedSchema;

thread_local! {
    static SELECT: Cell<fn() -> DefinitionId> = const { Cell::new(LeafSchema::declaration) };
}

impl RecordSchema for SelectedSchema {
    fn declaration() -> DefinitionId {
        SELECT.get()()
    }
}

#[test]
fn source_free_registration_reconciles_recursive_fields_and_exact_mutability() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let inspect = program
        .bind::<(ValueRoot<TreeValue>,), i32>("inspect")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let root = actor
        .encode_value(tree(), Default::default(), &cancel)
        .unwrap();
    assert_eq!(
        actor.call_with_cancel(inspect, (&root,), &cancel).unwrap(),
        42
    );

    // A provider may choose another declaration on its next query.
    // Keep the admitted Leaf identity with its fields for this conversion.
    let leaf = || NamedRecord::<SelectedSchema, Leaf>::new(Leaf { value: 17 });
    SELECT.set(|| {
        SELECT.set(OtherLeafSchema::declaration);
        LeafSchema::declaration()
    });
    let saved = actor
        .encode_value(leaf(), Default::default(), &cancel)
        .unwrap();
    let error = actor
        .encode_value(leaf(), Default::default(), &cancel)
        .err()
        .unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
    assert!(error.to_string().contains("linked aggregate layout"));
    // A stable decoder must recover the first declaration, even if the
    // encoder would have received another answer to a second query.
    SELECT.set(LeafSchema::declaration);
    let copy = actor
        .decode_value(&saved, Default::default(), &cancel)
        .unwrap();
    assert_eq!(copy.0.value, 17);

    let TyKind::Struct(reference) = ValueRoot::<TreeValue>::ty().kind().clone() else {
        panic!("expected the declared struct");
    };
    assert_eq!(reference.declaration, TreeSchema::declaration());

    let engine = install(None, &cancel, |package| {
        package.bind_derived_record::<TreeSchema, Tree>()
    })
    .unwrap();
    let readonly = include_str!("fixtures/native/schema-tree-readonly-provider.kgr");
    let alternate_client = include_str!("fixtures/native/schema_tree_readonly.kgr");
    let candidate = product("data", readonly, alternate_client, None, &cancel);
    assert!(matches!(
        engine.link(candidate, &cancel),
        Err(LinkError::RecordSchema(id)) if id == LeafSchema::declaration()
    ));
}

#[test]
fn failed_batch_does_not_publish_the_prior_rust_mapping() {
    let cancel = CancellationToken::default();
    let failed = install(None, &cancel, |package| {
        package.bind_derived_record::<LeafSchema, Leaf>()?;
        package.bind_derived_record::<OtherLeafSchema, Leaf>()
    });
    assert!(
        matches!(failed, Err(InstallError::RecordSchema(id)) if id == OtherLeafSchema::declaration())
    );
    assert!(
        install(None, &cancel, |package| package
            .bind_derived_record::<OtherLeafSchema, Leaf>())
        .is_ok()
    );
    assert_ne!(
        ValueRoot::<NamedRecord<LeafSchema, Leaf>>::ty(),
        ValueRoot::<NamedRecord<OtherLeafSchema, Leaf>>::ty(),
    );
}

#[test]
fn owned_recursive_values_and_enum_payloads_survive_script_mutation_and_collection() {
    let cancel = CancellationToken::default();
    let engine = install(None, &cancel, |package| {
        package.bind_derived_record::<ChoiceSchema, Choice>()
    })
    .unwrap();
    let choices = engine
        .link(product("data", DATA, CLIENT, None, &cancel), &cancel)
        .unwrap();
    let program = program(&cancel);
    let edit = program.bind::<(ValueRoot<TreeValue>,), ()>("edit").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    let before = tree();
    let root = actor
        .encode_value(before.clone(), Default::default(), &cancel)
        .unwrap();
    let mut copy = actor
        .decode_value(&root, Default::default(), &cancel)
        .unwrap();
    copy.0.leaf.0.value = 99;
    assert_eq!(
        actor
            .decode_value(&root, Default::default(), &cancel)
            .unwrap(),
        before
    );
    actor.call_with_cancel(edit, (&root,), &cancel).unwrap();
    for _ in 0..256 {
        actor
            .encode_value(before.clone(), Default::default(), &cancel)
            .unwrap();
    }
    let captured = actor
        .decode_value(&root, Default::default(), &cancel)
        .unwrap();
    assert_eq!(captured.0.leaf.0.value, 12);
    assert_eq!(captured.0.children, before.0.children);
    assert_eq!(copy.0.leaf.0.value, 99);

    let mut actor = choices.runtime(Default::default());
    SELECT.set(ChoiceSchema::declaration);
    let empty = choices
        .bind::<(), ValueRoot<NamedRecord<SelectedSchema, Choice>>>("empty_choice")
        .unwrap();
    // The verified return type belongs to the bound function.
    SELECT.set(OtherLeafSchema::declaration);
    let saved = actor.call_with_cancel(empty, (), &cancel).unwrap();
    SELECT.set(ChoiceSchema::declaration);
    let copy = actor
        .decode_value(&saved, Default::default(), &cancel)
        .unwrap();
    assert_eq!(copy.0, Choice::Empty);
    for input in [
        Choice::Empty,
        Choice::Leaf(NamedRecord::new(Leaf { value: 23 })),
    ] {
        let root = actor
            .encode_value(ChoiceValue::new(input.clone()), Default::default(), &cancel)
            .unwrap();
        assert_eq!(
            actor
                .decode_value(&root, Default::default(), &cancel)
                .unwrap()
                .0,
            input
        );
    }
}

#[test]
fn char_structural_records_preserve_their_generic_container_applications() {
    type Chars = ((char, char, char), Option<char>, Result<char, char>);

    let cancel = CancellationToken::default();
    let linked = program(&cancel);
    let call = linked
        .bind::<(ValueRoot<Chars>,), ValueRoot<Chars>>("chars")
        .unwrap();
    let mut actor = linked.runtime(Default::default());
    for input in [
        (('\0', 'é', '🙂'), Some('a'), Ok(char::MAX)),
        (('\'', '0', '雪'), None, Err('!')),
    ] {
        let rooted = actor
            .encode_value(input, Default::default(), &cancel)
            .unwrap();
        let copied = actor.call_with_cancel(call, (&rooted,), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_value(&copied, Default::default(), &cancel)
                .unwrap(),
            input
        );
    }
}

struct Incomplete {
    duplicate: bool,
    panic: bool,
}

impl Record for Incomplete {
    const RECORD_KIND: RecordKind = RecordKind::Struct;

    fn write(self, fields: &mut RecordWriter<'_, '_, '_>) -> Result<(), NativeFault> {
        fields.field("leaf", NamedRecord::<LeafSchema, _>::new(Leaf { value: 1 }))?;
        assert!(!self.panic, "record child conversion unwind");
        if self.duplicate {
            fields.field("leaf", NamedRecord::<LeafSchema, _>::new(Leaf { value: 2 }))?;
        }
        Ok(())
    }

    fn read(_: &mut RecordReader<'_, '_, '_>) -> Result<Self, NativeFault> {
        unreachable!()
    }
}

#[test]
fn record_exits_retire_failed_conversion_roots_without_consuming_the_actor() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    let restricted = ConversionLimits {
        max_depth: 2,
        ..Default::default()
    };
    let original = actor
        .encode_value(tree(), Default::default(), &cancel)
        .unwrap();
    let error = actor
        .encode_value(tree(), restricted, &cancel)
        .err()
        .unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert!(error.to_string().contains("field children"));
    assert_eq!(
        actor
            .decode_value(&original, restricted, &cancel)
            .err()
            .unwrap()
            .kind(),
        RuntimeErrorKind::ResourceLimitExceeded,
    );
    for (duplicate, message) in [(false, "missing record"), (true, "duplicate record")] {
        let failure = actor
            .encode_value(
                NamedRecord::<TreeSchema, _>::new(Incomplete {
                    duplicate,
                    panic: false,
                }),
                Default::default(),
                &cancel,
            )
            .err()
            .unwrap();
        assert!(failure.to_string().contains(message), "{failure}");
    }
    for _ in 0..100 {
        assert!(
            catch_unwind(AssertUnwindSafe(|| actor.encode_value(
                NamedRecord::<TreeSchema, _>::new(Incomplete {
                    duplicate: false,
                    panic: true
                }),
                Default::default(),
                &cancel,
            )))
            .is_err()
        );
    }
    assert_eq!(
        actor
            .decode_value(&original, Default::default(), &cancel)
            .unwrap(),
        tree()
    );
}
