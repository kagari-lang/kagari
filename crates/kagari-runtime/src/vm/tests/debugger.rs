mod control;
mod references;

use std::thread;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_source::source::SourceFile;
use rstest::rstest;

use super::{Argument, RuntimeLimits, Value, Vm, function, link_core_fixture, verify};
use crate::{
    api::compact_fixture::compile_fixture,
    debugger::{
        Breakpoint, DebugCommand, DebugError, DebugEvent, EditValue, FrameOrigin, InspectHandle,
        InspectPolicy, InspectQuery, InspectReply, MAX_PAGE, Page, Variable,
    },
};

const URI: &str = "stopped-edits.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/debug/stopped-edits.kgr");
const TITLE: &str = "a fresh debugger string reachable only through an old parent";
const PAGE: Page = Page {
    start: 0,
    count: MAX_PAGE,
};

fn variables(reply: InspectReply) -> Vec<Variable> {
    let InspectReply::Variables { variables, .. } = reply else {
        panic!("expected variables")
    };
    variables
}

fn named<'a>(vars: &'a [Variable], name: &str) -> &'a Variable {
    vars.iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("missing {name}: {vars:?}"))
}

fn children(parent: InspectHandle, page: Page) -> InspectQuery {
    InspectQuery::Children {
        parent,
        page,
        invoke_getters: false,
    }
}

fn local_pc(product: &VerifiedCompactProgram, name: &str, names: &[&str]) -> usize {
    let wire = function(product, name).0;
    let debug = &product.program().functions[wire.index()].debug;
    product
        .instructions(wire)
        .unwrap()
        .iter()
        .map(|op| op.start_pc)
        .find(|&pc| {
            names.iter().all(|name| {
                debug
                    .locals
                    .iter()
                    .any(|local| local.name == *name && local.pcs.contains(&(pc as u32)))
            })
        })
        .unwrap_or_else(|| panic!("no simultaneous homes: {:?}", debug.locals))
}

#[test]
fn edits_cell_payload_but_not_flattened_enum_or_value_fields() {
    let cancel = CancellationToken::default();
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], &cancel);
    let product = VerifiedCompactProgram::new(draft, &cancel)
        .unwrap()
        .authorize_dedicated_debug_homes(&cancel)
        .unwrap();
    let (wire, captured) = function(&product, "captured");
    let pc = local_pc(&product, "captured", &["total", "lookup", "flat"]);
    let image = link_core_fixture(product, &cancel);
    let body = image
        .revision
        .function(image.function_ref(&captured).unwrap())
        .unwrap();
    let flat = body
        .debug_locals()
        .iter()
        .find(|v| v.name == "flat" && v.pcs.contains(&(pc as u32)))
        .unwrap();
    assert!(
        body.values
            .as_ref()
            .unwrap()
            .home(usize::from(flat.slot))
            .is_some()
    );
    let site = Breakpoint {
        image_id: image.revision.image_id(),
        body_index: wire.index() as u32,
        pc,
    };
    let entry = image.bind_named(&captured).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpoints(vec![site]))
        .unwrap();
    let worker = thread::spawn(move || vm.run_named(&entry, &[Argument::Scalar(9)], &cancel));
    let DebugEvent::Stopped { id, site: hit, .. } = endpoint.recv().unwrap() else {
        panic!("unexpected log output")
    };
    assert_eq!(hit, site);
    let inspect = |query| endpoint.inspect(id, query);
    let locals = variables(
        inspect(InspectQuery::Locals {
            depth: 0,
            page: PAGE,
        })
        .unwrap(),
    );
    let cell = named(&locals, "total");
    assert!(cell.binding.unwrap().cell && cell.writable);
    assert_eq!(cell.value, "9");
    let lookup = named(&locals, "lookup");
    assert_eq!(lookup.value, "Found");
    assert!(!lookup.writable);
    let payload = variables(inspect(children(lookup.handle, PAGE)).unwrap());
    assert_eq!(payload.len(), 1);
    assert!(!payload[0].writable);
    let fields = variables(inspect(children(payload[0].handle, PAGE)).unwrap());
    let bits = named(&fields, "bits");
    assert_eq!(bits.value, "9");
    let set = |v: &Variable| {
        inspect(InspectQuery::SetVariable {
            target: v.handle,
            value: EditValue::Scalar("33".into()),
        })
    };
    assert_eq!(set(bits).unwrap_err(), DebugError::ReadOnly);
    assert_eq!(set(lookup).unwrap_err(), DebugError::ReadOnly);
    let flat = named(&locals, "flat");
    assert!(flat.binding.unwrap().mutable && !flat.writable);
    let fields = variables(inspect(children(flat.handle, PAGE)).unwrap());
    let bits = named(&fields, "bits");
    assert_eq!(bits.value, "10");
    assert!(!bits.writable);
    assert_eq!(set(flat).unwrap_err(), DebugError::ReadOnly);
    assert_eq!(set(bits).unwrap_err(), DebugError::ReadOnly);
    set(cell).unwrap();
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    assert!(matches!(worker.join().unwrap(), Ok(Value::Scalar(52))));
}

#[rstest]
#[case::trusted(true)]
#[case::independent(false)]
fn live_edits_require_authority_and_remember_young_edges(#[case] trusted: bool) {
    let cancel = CancellationToken::default();
    let mut draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], &cancel);
    if !trusted {
        for body in &mut draft.functions {
            for local in &mut body.debug.locals {
                local.mutable = true;
            }
        }
    }
    let product = if trusted {
        VerifiedCompactProgram::new(draft, &cancel)
            .unwrap()
            .authorize_dedicated_debug_homes(&cancel)
            .unwrap()
    } else {
        // Admit the forged F6 records from the wire, without compiler authority.
        verify(draft)
    };
    let (wire, change) = function(&product, "change");
    let make = function(&product, "make").1;
    let read = function(&product, "read").1;
    let pc = local_pc(
        &product,
        "change",
        &["item", "amount", "numbers", "replacement"],
    );
    let image = link_core_fixture(product, &cancel);
    let site = Breakpoint {
        image_id: image.revision.image_id(),
        body_index: wire.index() as u32,
        pc,
    };
    let [make, change, read] = [make, change, read].map(|id| image.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let Value::Ref(item) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!()
    };
    // SAFETY: idle; the registered root promotes the only parent before the edit.
    unsafe { vm.heap.collect_due(&[], 0) }.unwrap();
    let promoted = vm.heap.live_bytes();
    let endpoint = vm.listen_debugger(InspectPolicy {
        private_script_fields: trusted,
        host_getters: false,
    });
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpoints(vec![site]))
        .unwrap();
    let worker = thread::spawn(move || {
        let args = [Argument::Ref(&item), Argument::Scalar(3)];
        let Value::Scalar(result) = vm.run_named(&change, &args, &cancel).unwrap() else {
            panic!()
        };
        // SAFETY: no active banks or inspector roots. Both arrays are garbage;
        // only the remembered parent can keep a young replacement alive.
        unsafe { vm.heap.collect_due(&[], 0) }.unwrap();
        if trusted {
            assert!(vm.heap.live_bytes() >= promoted + TITLE.len());
        }
        let Value::Ref(text) = vm.run_named(&read, &args[..1], &cancel).unwrap() else {
            panic!()
        };
        let slot = vm.heap.root_slot(text.root()).unwrap();
        // SAFETY: rooted result of the typed String entry.
        assert_eq!(
            unsafe { vm.heap.string(slot) }.unwrap(),
            if trusted { TITLE } else { "before" }
        );
        (vm, result)
    });
    let DebugEvent::Stopped { id, .. } = endpoint.recv().unwrap() else {
        panic!("unexpected log output")
    };
    let inspect = |query| endpoint.inspect(id, query);
    assert_eq!(
        inspect(InspectQuery::Stack(Page {
            start: 0,
            count: MAX_PAGE + 1
        }))
        .unwrap_err(),
        DebugError::Budget
    );
    let InspectReply::Stack { total, frames } = inspect(InspectQuery::Stack(PAGE)).unwrap() else {
        panic!()
    };
    assert_eq!(total, 1);
    assert_eq!(frames[0].site, site);
    assert_eq!(frames[0].function, "change");
    let Some(FrameOrigin::Source {
        uri,
        span,
        fingerprint,
        ..
    }) = &frames[0].origin
    else {
        panic!("{frames:?}")
    };
    assert!(uri.ends_with(URI));
    assert_ne!(*fingerprint, [0; 32]);
    assert!(span.start < span.end && span.end as usize <= SOURCE.len());
    let locals = variables(
        inspect(InspectQuery::Locals {
            depth: 0,
            page: PAGE,
        })
        .unwrap(),
    );
    let item = named(&locals, "item");
    let amount = named(&locals, "amount");
    let numbers = named(&locals, "numbers");
    let input = named(&locals, "input");
    assert!(!input.writable);
    assert_eq!(input.binding.unwrap().mutable, !trusted);
    assert_eq!(amount.value, "3");
    assert_eq!(amount.writable, trusted);
    assert!(numbers.indexed);
    let fields = variables(inspect(children(item.handle, PAGE)).unwrap());
    assert_eq!(fields.len(), if trusted { 3 } else { 2 });
    assert_eq!(named(&fields, "count").value, "4");
    let InspectReply::Variables {
        total,
        variables: page,
    } = inspect(children(numbers.handle, Page { start: 1, count: 1 })).unwrap()
    else {
        panic!()
    };
    assert_eq!((total, page.len(), page[0].value.as_str()), (3, 1, "2"));
    let set = |var: &Variable, value| {
        inspect(InspectQuery::SetVariable {
            target: var.handle,
            value,
        })
    };
    let scalar = |var: &Variable, text: &str| set(var, EditValue::Scalar(text.into()));
    if trusted {
        let hidden = named(&fields, "hidden");
        assert_eq!(hidden.value, "5");
        assert!(!hidden.writable);
        assert_eq!(scalar(hidden, "0").unwrap_err(), DebugError::ReadOnly);
        let reread = variables(inspect(children(item.handle, PAGE)).unwrap());
        assert_eq!(named(&reread, "hidden").value, "5");
        assert_eq!(
            scalar(amount, "2147483648").unwrap_err(),
            DebugError::TypeMismatch
        );
        assert_eq!(
            set(item, EditValue::Reference(numbers.handle)).unwrap_err(),
            DebugError::TypeMismatch
        );
        // The immutable parameter aliases the writable local, but cannot
        // donate its own authority to it, even at a root coordinate.
        assert_eq!(
            set(item, EditValue::Reference(input.handle)).unwrap_err(),
            DebugError::ReadOnly
        );
        scalar(amount, "10").unwrap();
        scalar(named(&fields, "count"), "20").unwrap();
        scalar(&page[0], "30").unwrap();
        set(named(&fields, "title"), EditValue::String(TITLE.into())).unwrap();
        assert_eq!(
            inspect(children(item.handle, PAGE)).unwrap_err(),
            DebugError::StaleHandle
        );
        let refreshed = variables(
            inspect(InspectQuery::Locals {
                depth: 0,
                page: PAGE,
            })
            .unwrap(),
        );
        let replacement = named(&refreshed, "replacement");
        assert_eq!(
            set(replacement, EditValue::Reference(numbers.handle)).unwrap_err(),
            DebugError::StaleHandle
        );
        set(
            replacement,
            EditValue::Reference(named(&refreshed, "numbers").handle),
        )
        .unwrap();
    } else {
        assert!(
            fields
                .iter()
                .all(|field| !field.writable && field.name != "hidden")
        );
        assert_eq!(
            set(input, EditValue::Reference(item.handle)).unwrap_err(),
            DebugError::ReadOnly
        );
        assert_eq!(
            scalar(named(&fields, "count"), "20").unwrap_err(),
            DebugError::ReadOnly
        );
        assert_eq!(scalar(amount, "10").unwrap_err(), DebugError::ReadOnly);
        assert_eq!(scalar(&page[0], "30").unwrap_err(), DebugError::ReadOnly);
        inspect(InspectQuery::ReleaseHandles).unwrap();
        assert_eq!(
            inspect(children(item.handle, PAGE)).unwrap_err(),
            DebugError::StaleHandle
        );
    }
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    let (_vm, result) = worker.join().unwrap();
    assert_eq!(result, if trusted { 90 } else { 14 });
    assert_eq!(
        inspect(InspectQuery::Stack(PAGE)).unwrap_err(),
        DebugError::StaleStop
    );
}
