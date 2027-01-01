//! A visitor failure releases its captured children, including on unwind.

use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind},
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_derive::KagariSchema;
use kagari_runtime::{
    compact::{
        InstallError, Program, RecordFieldType, RecordRegistration, RecordSchema, RuntimeLimits,
        SerdeFieldType, SerdeRecord, ValueRoot,
    },
    error::RuntimeErrorKind,
};
use kagari_types::ty::Ty;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::PROVIDER;
use crate::{declaration, install, product};

#[derive(Debug, PartialEq, Serialize, Deserialize, KagariSchema)]
struct Graph {
    value: FallibleVisitor,
    children: Option<Box<Graph>>,
}

struct GraphSchema;

impl RecordSchema for GraphSchema {
    fn declaration() -> DefinitionId {
        declaration("serde", DefinitionKind::Struct, "Graph")
    }
}

#[derive(Debug, PartialEq)]
struct FallibleVisitor(i32);

thread_local! { static PANIC: Cell<bool> = const { Cell::new(false) }; }

impl RecordFieldType for FallibleVisitor {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
        registration.field::<i32>()
    }
}

impl SerdeFieldType for FallibleVisitor {}

impl Serialize for FallibleVisitor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i32(self.0)
    }
}

impl<'de> Deserialize<'de> for FallibleVisitor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = i32::deserialize(deserializer)?;
        assert!(!PANIC.replace(false), "Serde child visitor unwind");
        Ok(Self(value))
    }
}

fn fixture(cancel: &CancellationToken) -> Program {
    let engine = install(None, cancel, |package| {
        package.bind_derived_record::<GraphSchema, Graph>()
    })
    .unwrap();
    engine
        .link(
            product(
                "serde",
                PROVIDER,
                include_str!("../fixtures/native/serde_graph.kgr"),
                None,
                cancel,
            ),
            cancel,
        )
        .unwrap()
}

type Value = SerdeRecord<GraphSchema, Graph>;

fn graph() -> Value {
    Value::new(Graph {
        value: FallibleVisitor(1),
        children: Some(Box::new(Graph {
            value: FallibleVisitor(2),
            children: None,
        })),
    })
}

#[test]
fn a_panicking_owned_visitor_retires_partial_graphs_before_the_next_call() {
    let cancel = CancellationToken::default();
    let program = fixture(&cancel);
    let read = program.bind::<(ValueRoot<Value>,), i32>("inspect").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    for _ in 0..100 {
        let root = actor
            .encode_value(graph(), Default::default(), &cancel)
            .unwrap();
        PANIC.set(true);
        assert!(
            catch_unwind(AssertUnwindSafe(|| actor.decode_value(
                &root,
                Default::default(),
                &cancel
            )))
            .is_err()
        );
        assert_eq!(actor.call_with_cancel(read, (&root,), &cancel).unwrap(), 1);
    }
    let root = actor
        .encode_value(graph(), Default::default(), &cancel)
        .unwrap();
    let decoded = actor
        .decode_value(&root, Default::default(), &cancel)
        .unwrap()
        .0;
    assert_eq!(decoded.children.unwrap().value, FallibleVisitor(2));
}

#[test]
fn serde_owned_graph_rejects_actual_cycles_through_recursive_enums() {
    let cancel = CancellationToken::default();
    let program = fixture(&cancel);
    let cycle = program.bind::<(ValueRoot<Value>,), ()>("cycle").unwrap();
    let clear = program.bind::<(ValueRoot<Value>,), ()>("clear").unwrap();
    let mut actor = program.runtime(Default::default());
    let root = actor
        .encode_value(graph(), Default::default(), &cancel)
        .unwrap();
    actor.call_with_cancel(cycle, (&root,), &cancel).unwrap();
    let failure = actor
        .decode_value(&root, Default::default(), &cancel)
        .err()
        .unwrap();
    assert_eq!(failure.kind(), RuntimeErrorKind::ModuleValidation);
    let message = failure.to_string();
    assert!(
        message.contains("cycle") && message.contains("field children"),
        "{message}"
    );
    actor.call_with_cancel(clear, (&root,), &cancel).unwrap();
    let recovered = actor
        .decode_value(&root, Default::default(), &cancel)
        .unwrap()
        .0;
    assert_eq!(recovered.value, FallibleVisitor(1));
    assert!(recovered.children.is_none());
}
