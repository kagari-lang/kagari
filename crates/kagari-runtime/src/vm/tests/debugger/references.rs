use std::thread;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{program::LocalKind, verify::VerifiedCompactProgram};
use kagari_source::source::SourceFile;
use rstest::rstest;

use crate::{
    api::compact_fixture::compile_fixture,
    code::NamedEntry,
    debugger::{
        Breakpoint, DebugCommand, DebugEndpoint, DebugError, DebugEvent, EditValue, InspectHandle,
        InspectQuery, InspectReply, MAX_HANDLES, MAX_TEXT, Page, StopId,
    },
    vm::{
        Argument, RuntimeLimits, TypedRoot, Value, Vm,
        tests::{function, interpolation::root_string, link_core_fixture},
    },
};

use super::{PAGE, TITLE, children, local_pc, named, variables};

const SOURCE: &str = include_str!("../../../../tests/fixtures/debug/stopped-references.kgr");
const FIRST: Page = Page { start: 0, count: 1 };

enum Parent {
    Array(usize),
    Cell,
}

struct Subject {
    vm: Vm,
    root: TypedRoot,
    read: NamedEntry,
    endpoint: DebugEndpoint,
}

impl Parent {
    fn prepare(&self, seed: &str) -> Subject {
        let cancel = CancellationToken::default();
        let draft = compile_fixture(
            SourceFile::new("stopped-references.kgr", SOURCE),
            None,
            &[],
            &cancel,
        );
        let product = VerifiedCompactProgram::new(draft, &cancel)
            .unwrap()
            .authorize_dedicated_debug_homes(&cancel)
            .unwrap();
        let (make, read, body, pc) = match self {
            Self::Array(_) => (
                "make_array",
                "read_array",
                function(&product, "read_array").0.index(),
                local_pc(&product, "read_array", &["values"]),
            ),
            Self::Cell => {
                let (body, capture) = product
                    .program()
                    .functions
                    .iter()
                    .enumerate()
                    .find_map(|(index, body)| {
                        body.debug
                            .locals
                            .iter()
                            .find(|v| v.kind == LocalKind::Capture && v.name == "held")
                            .map(|v| (index, v))
                    })
                    .unwrap();
                ("make_cell", "read_cell", body, capture.pcs.start as usize)
            }
        };
        let image = link_core_fixture(product, &cancel);
        let site = Breakpoint {
            image_id: image.revision.image_id(),
            body_index: body.try_into().unwrap(),
            pc,
        };
        let make = image.bind_export(make).unwrap();
        let read = image.bind_export(read).unwrap();
        let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
        let seed = root_string(&mut vm, seed);
        let mut args = vec![Argument::Ref(&seed)];
        if let Self::Array(length) = self {
            args.push(Argument::Scalar(*length as u64));
        }
        let Value::Ref(root) = vm.run_named(&make, &args, &cancel).unwrap() else {
            panic!("expected a managed parent")
        };
        let endpoint = vm.listen_debugger(Default::default());
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint
            .send(DebugCommand::SetBreakpoints(vec![site]))
            .unwrap();
        Subject {
            vm,
            root,
            read,
            endpoint,
        }
    }

    fn target(&self, endpoint: &DebugEndpoint, id: StopId, expected: &str) -> InspectHandle {
        let locals = variables(
            endpoint
                .inspect(
                    id,
                    InspectQuery::Locals {
                        depth: 0,
                        page: PAGE,
                    },
                )
                .unwrap(),
        );
        let target = match self {
            Self::Array(_) => {
                let array = named(&locals, "values");
                assert!(array.writable && array.indexed);
                variables(endpoint.inspect(id, children(array.handle, FIRST)).unwrap())
                    .pop()
                    .unwrap()
            }
            Self::Cell => {
                let cell = locals.into_iter().find(|v| v.name == "held").unwrap();
                assert!(cell.binding.unwrap().cell);
                cell
            }
        };
        assert!(target.writable);
        assert_eq!(target.value, format!("{expected:?}"));
        target.handle
    }
}

#[rstest]
#[case::array(Parent::Array(2))]
#[case::reference_cell(Parent::Cell)]
fn remembered_edit_survives_minor_and_old_coordinates_never_rebind(#[case] parent: Parent) {
    let Subject {
        mut vm,
        root,
        read,
        endpoint,
    } = parent.prepare("original");
    // SAFETY: idle actor; the registered array or closure promotes its entire graph.
    unsafe { vm.heap.collect_due(&[], 0) }.unwrap();
    let promoted = vm.heap.live_bytes();
    let worker = thread::spawn(move || {
        let cancel = CancellationToken::default();
        let args = [Argument::Ref(&root)];
        // Drop the result before collecting: the edited edge must be the only owner.
        drop(vm.run_named(&read, &args, &cancel).unwrap());
        let edited = vm.heap.live_bytes();
        assert!(edited >= promoted + TITLE.len());
        vm.heap.alloc_leaf(0, &[42]).unwrap();
        assert!(vm.heap.live_bytes() > edited);
        // SAFETY: idle again, no debug handles or temporary result roots. The
        // minor must reclaim the unrooted leaf but keep the replacement String.
        unsafe { vm.heap.collect_due(&[], 0) }.unwrap();
        assert_eq!(vm.heap.live_bytes(), edited);
        let Value::Ref(result) = vm.run_named(&read, &args, &cancel).unwrap() else {
            panic!("expected String")
        };
        let slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: the script result roots the checked String.
        assert_eq!(unsafe { vm.heap.string(slot) }.unwrap(), TITLE);
    });
    let DebugEvent::Stopped { id, site, .. } = endpoint.recv().unwrap() else {
        panic!("unexpected log output")
    };
    let original = parent.target(&endpoint, id, "original");
    let set = |target, text| InspectQuery::SetVariable {
        target,
        value: EditValue::String(text),
    };
    assert_eq!(
        endpoint
            .inspect(id, set(original, "x".repeat(MAX_TEXT + 1)))
            .unwrap_err(),
        DebugError::Budget
    );
    assert_eq!(parent.target(&endpoint, id, "original"), original);
    assert!(matches!(
        endpoint.inspect(id, set(original, TITLE.into())),
        Ok(InspectReply::Updated)
    ));
    let updated = parent.target(&endpoint, id, TITLE);
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    let DebugEvent::Stopped {
        id: next,
        site: again,
        ..
    } = endpoint.recv().unwrap()
    else {
        panic!("unexpected log output")
    };
    assert_eq!(again, site);
    assert_ne!(next, id);
    let current = parent.target(&endpoint, next, TITLE);
    assert_ne!(current, original);
    assert_eq!(
        endpoint.inspect(id, children(updated, FIRST)).unwrap_err(),
        DebugError::StaleStop
    );
    // Both stops allocated the same paths in the same order.
    for stale in [original, updated] {
        assert_eq!(
            endpoint
                .inspect(next, set(stale, "wrong".into()))
                .unwrap_err(),
            DebugError::StaleHandle
        );
    }
    endpoint.send(DebugCommand::Continue(next)).unwrap();
    worker.join().unwrap();
}

#[test]
fn failed_pages_roll_back_handle_charges_and_release_restores_capacity() {
    // Escaping control characters makes a legal page exceed the byte budget.
    let text = "\u{1}".repeat(512);
    let Subject {
        mut vm,
        root,
        read,
        endpoint,
    } = Parent::Array(MAX_HANDLES + PAGE.count).prepare(&text);
    let worker = thread::spawn(move || {
        let Value::Ref(result) = vm
            .run_named(
                &read,
                &[Argument::Ref(&root)],
                &CancellationToken::default(),
            )
            .unwrap()
        else {
            panic!("expected String")
        };
        let slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: the registered result is a live String from this heap.
        assert_eq!(unsafe { vm.heap.string(slot) }.unwrap(), text);
    });
    let DebugEvent::Stopped { id, .. } = endpoint.recv().unwrap() else {
        panic!("unexpected log output")
    };
    let locals = || {
        variables(
            endpoint
                .inspect(
                    id,
                    InspectQuery::Locals {
                        depth: 0,
                        page: PAGE,
                    },
                )
                .unwrap(),
        )
    };
    let bindings = locals();
    let array = named(&bindings, "values");
    assert_eq!(array.children, MAX_HANDLES + PAGE.count);
    let page = |start, count| endpoint.inspect(id, children(array.handle, Page { start, count }));
    // Failed requests use disjoint indices so reusing a leaked path cannot
    // mask missing rollback, either on byte overflow or handle exhaustion.
    assert_eq!(
        page(MAX_HANDLES, PAGE.count).unwrap_err(),
        DebugError::Budget
    );
    // Leave one coordinate free. A two-element page must fail atomically.
    let last = MAX_HANDLES - bindings.len() - 1;
    for start in (0..last).step_by(16) {
        let count = (last - start).min(16);
        assert_eq!(variables(page(start, count).unwrap()).len(), count);
    }
    assert_eq!(page(last + 1, 2).unwrap_err(), DebugError::Budget);
    let item = variables(page(last, 1).unwrap()).pop().unwrap();
    assert_eq!(item.name, format!("[{last}]"));
    assert_eq!(page(last + 1, 1).unwrap_err(), DebugError::Budget);
    assert_eq!(variables(page(last, 1).unwrap())[0].handle, item.handle);
    assert!(variables(page(usize::MAX, 1).unwrap()).is_empty());
    endpoint.inspect(id, InspectQuery::ReleaseHandles).unwrap();
    let fresh = named(&locals(), "values").handle;
    assert_eq!(page(0, 1).unwrap_err(), DebugError::StaleHandle);
    let tail = variables(
        endpoint
            .inspect(
                id,
                children(
                    fresh,
                    Page {
                        start: array.children - 1,
                        count: 2,
                    },
                ),
            )
            .unwrap(),
    );
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].name, format!("[{}]", array.children - 1));
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    worker.join().unwrap();
}
