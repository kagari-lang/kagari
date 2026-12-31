use super::{call_fixture, wide_loop};
use crate::{
    artifact::{AdmissionMode, admit},
    patch::Patch,
    program::{CompactProgram, FuncDebugInfo, LocalKind, Origin},
    verify::VerifiedCompactProgram,
    wire::{self, archive},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{abi::representation::SlotBank, ids::FunctionRef};
use std::{num::NonZeroUsize, ptr, sync::Barrier, thread};

fn images(program: &CompactProgram) -> (VerifiedCompactProgram, VerifiedCompactProgram) {
    let cancel = CancellationToken::default();
    let bytes = wire::encode(program, &cancel).unwrap();
    let eager = admit(&bytes, &[], AdmissionMode::Debuggable, &cancel).unwrap();
    let lazy = admit(&bytes, &[], AdmissionMode::Execution, &cancel).unwrap();
    assert!(eager.lazy_diagnostics().is_none());
    assert!(!lazy.diagnostics_preserved());
    assert!(lazy.program().source_manifest.is_none());
    for body in &lazy.program().functions {
        assert_eq!(body.debug, FuncDebugInfo::default());
    }
    let map = lazy.lazy_diagnostics().unwrap();
    assert_eq!(map.document(0), None);
    assert!(!map.is_materialized());
    (eager, lazy)
}

fn can_rebuild(image: VerifiedCompactProgram) -> bool {
    image
        .rebuild(
            Patch::default(),
            &Default::default(),
            NonZeroUsize::MIN,
            &CancellationToken::default(),
        )
        .is_some()
}

#[test]
fn exact_wide_loop_and_poll_match_eager_without_restoring_watches() {
    let (mut program, lp, poll, _) = wide_loop();
    program.functions[0].debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 0..4,
    };
    let (eager, lazy) = images(&program);
    assert!(eager.diagnostics_preserved());
    let body = &eager.program().functions[0];
    assert_eq!(body.debug.locals, program.functions[0].debug.locals);
    assert_eq!(body.debug.origins.len(), 2);
    let cancel = CancellationToken::default();
    let map = lazy.lazy_diagnostics().unwrap();
    let taken = eager.for_loop_back_edge_origin(FunctionRef::new(0), lp as usize);
    assert_eq!(
        taken,
        Some(&Origin::Source {
            file: 0,
            span: 4..9
        })
    );
    assert_eq!(map.origin(0, poll as usize, &cancel), Ok(taken));
    for pc in 0..=body.words.len() {
        let expected = body
            .debug
            .origins
            .iter()
            .find(|p| p.pc as usize == pc)
            .map(|p| &p.origin);
        assert_eq!(map.origin(0, pc, &cancel), Ok(expected), "pc {pc}");
    }
    assert_eq!(map.origin(0, usize::MAX, &cancel), Ok(None));
    assert_eq!(map.origin(1, lp as usize, &cancel), Ok(None));
    assert_eq!(
        map.document(0),
        Some(&program.source_manifest.unwrap().documents[0])
    );
    assert_eq!(map.document(1), None);
    let exact = |image| {
        archive::encode_verified(
            image,
            archive::Delivery::Package,
            archive::installed(),
            &cancel,
        )
        .unwrap()
        .1
    };
    assert!(exact(&eager));
    assert!(!exact(&lazy));
    assert!(!lazy.diagnostics_preserved());
    assert!(!can_rebuild(lazy));
    assert!(can_rebuild(eager));
}

#[test]
fn cancelled_first_lookup_retries_concurrently_after_image_drop() {
    let (program, _, poll, _) = wide_loop();
    let (_, lazy) = images(&program);
    let map = lazy.into_parts().lazy_diagnostics.unwrap();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let pc = poll as usize;
    assert_eq!(map.origin(0, pc, &cancelled), Err(Cancelled));
    assert!(!map.is_materialized());
    assert_eq!(map.document(0), None);
    let barrier = Barrier::new(4);
    thread::scope(|scope| {
        let readers = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    map.origin(0, pc, &CancellationToken::default())
                        .unwrap()
                        .unwrap()
                })
            })
            .collect::<Vec<_>>();
        let points = readers
            .into_iter()
            .map(|reader| reader.join().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(points[0], &program.functions[0].debug.origins[1].origin);
        assert!(points.iter().all(|&point| ptr::eq(points[0], point)));
    });
    assert!(map.is_materialized());
    assert_eq!(map.document(0).unwrap().uri, "loop.kgr");
}

#[test]
fn malformed_positions_discard_even_an_independent_function_permanently() {
    let (mut program, lp, poll, ret) = wide_loop();
    let mut other = call_fixture().functions.pop().unwrap();
    other.debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 10..20,
    };
    program.functions.insert(0, other);
    let cancel = CancellationToken::default();
    let check = |program: &CompactProgram| {
        let (eager, lazy) = images(program);
        assert!(!eager.diagnostics_preserved());
        assert!(eager.program().source_manifest.is_none());
        let map = lazy.lazy_diagnostics().unwrap();
        assert_eq!(map.origin(0, 0, &cancel), Ok(None));
        assert!(map.is_materialized());
        assert_eq!(map.document(0), None);
        assert_eq!(map.origin(1, poll as usize, &cancel), Ok(None));
        assert_eq!(map.origin(0, 0, &cancel), Ok(None));
    };
    let (_, valid) = images(&program);
    assert_eq!(
        valid.lazy_diagnostics().unwrap().origin(0, 0, &cancel),
        Ok(Some(&program.functions[0].debug.origins[0].origin))
    );
    assert_eq!(
        valid
            .lazy_diagnostics()
            .unwrap()
            .origin(1, poll as usize, &cancel),
        Ok(Some(&program.functions[1].debug.origins[1].origin))
    );
    for pc in [0, lp + 1, ret + 1] {
        let mut bad = program.clone();
        bad.functions[1].debug.origins[1].pc = pc;
        check(&bad);
    }
    for pc in [poll, ret] {
        let mut bad = program.clone();
        bad.functions[1].debug.origins[0].origin = Origin::Source {
            file: 0,
            span: 0..1,
        };
        bad.functions[1].debug.origins[0].pc = pc;
        check(&bad);
    }
    for (file, start, end) in [(1, 0, 1), (0, 7, 6), (0, 20, 21)] {
        let mut bad = program.clone();
        bad.functions[1].debug.origins[1].origin = Origin::Source {
            file,
            span: start..end,
        };
        check(&bad);
    }
    for pcs in [0..lp, lp..lp, lp..poll, poll..ret, lp..ret + 2] {
        let mut bad = program.clone();
        bad.functions[1].debug.locals[0].pcs = pcs;
        check(&bad);
    }
    for kind in [LocalKind::Parameter, LocalKind::Capture] {
        let mut bad = program.clone();
        let local = &mut bad.functions[1].debug.locals[0];
        local.kind = kind;
        local.depth = 1;
        check(&bad);
    }
    for (bank, slot) in [(SlotBank::Scalar, 257), (SlotBank::Ref, 0)] {
        let mut bad = program.clone();
        let local = &mut bad.functions[1].debug.locals[0];
        local.bank = bank;
        local.slot = slot;
        check(&bad);
    }
    program.source_manifest.as_mut().unwrap().documents[0].uri = "x".repeat(4097);
    check(&program);
}

#[test]
fn uninitialized_but_well_formed_watch_preserves_origins_only() {
    let (mut program, _, poll, _) = wide_loop();
    let body = &mut program.functions[0];
    body.scalars.push(body.scalars[0].clone());
    body.debug.locals[0].slot = 257;
    let (eager, lazy) = images(&program);
    assert!(!eager.diagnostics_preserved());
    let debug = &eager.program().functions[0].debug;
    assert!(debug.locals.is_empty());
    assert_eq!(debug.origins.len(), 1);
    let map = lazy.lazy_diagnostics().unwrap();
    assert_eq!(
        map.origin(0, poll as usize, &CancellationToken::default()),
        Ok(Some(&debug.origins[0].origin))
    );
    assert!(map.document(0).is_some());
    assert!(!can_rebuild(eager));
}
