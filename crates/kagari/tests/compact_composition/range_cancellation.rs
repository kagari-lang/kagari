use super::stripped::{engines, load};
use crate::edit::editor;
use kagari::engine::{
    core_engine,
    source::{ArtifactOptions, SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{Origin, contract::BodyRole},
    word::Opcode,
};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};
use kagari_runtime::{compact::DriveStatus, error::RuntimeErrorKind};
use kagari_source::source::SourceFile;

const URI: &str = "memory:///range-cancellation.kgr";
const SOURCE: &str =
    include_str!("../../../kagari-runtime/tests/fixtures/compact-kernel-range-cancellation.kgr");

#[test]
fn range_cancellation_reports_the_taken_back_edge_of_the_selected_body() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let original = session
        .compile_source(SourceFile::new(URI, SOURCE))
        .unwrap();
    let options = ArtifactOptions::default();
    let artifact = export(&original, Default::default()).unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    let product = artifact.program();
    for (engine, jit) in engines(|| core_engine(&cancel).unwrap()) {
        let program = engine
            .link(load(&bytes, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let mut actor = program.runtime(Default::default());
        let [open, closed, nested] =
            ["open", "closed", "nested"].map(|name| program.bind::<(i32, i32), i32>(name).unwrap());
        let saved = program.bind::<(i32,), i32>("saved").unwrap();
        let exercise = program.bind_async::<(i32, i32), i32>("exercise").unwrap();
        actor.start_backend_observation();
        assert_eq!(actor.call(open, (5, 5)).unwrap(), 11);
        assert_eq!(actor.call(open, (4, 5)).unwrap(), 11);
        assert_eq!(actor.call(closed, (i32::MAX, i32::MAX)).unwrap(), 22);
        assert_eq!(actor.call(nested, (0, 4)).unwrap(), 33);
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(counts.jit > 0, jit);
        assert_eq!(counts.interpreted > 0, !jit);
        assert_eq!(actor.call(saved, (3,)).unwrap(), 41);
        if !EXECUTION_CANCELLATION {
            continue;
        }

        // The observer injects cancellation at a reproducible word, independent
        // of scheduler timing. The third traversal is inside the nested loop.
        for mode in [0, 1, 2, 3] {
            if mode == 3 {
                let revised = SOURCE.replace("tag + 1", "tag + 2");
                editor(&original, &options.lowering)(&program, &revised);
                let mut fresh = program.runtime(Default::default());
                assert_eq!(fresh.call(saved, (3,)).unwrap(), 42);
            }
            let task = actor.submit(exercise, (mode, 100_000)).unwrap();
            let mut edges = 0;
            let mut edge = None;
            let status = actor
                .drive_observed(&mut |point| {
                    let op = point.opcode();
                    if matches!(op, Opcode::JumpBack | Opcode::JumpBackLong)
                        || op.loop_control().is_some()
                    {
                        edges += 1;
                        if edges == 3 {
                            edge = point.location(0);
                            task.cancel();
                        }
                    }
                })
                .unwrap();
            assert_eq!(status, DriveStatus::Idle);
            assert_eq!(edges, 3);
            let edge = edge.unwrap();
            let outcome = task.outcome().unwrap();
            let error = outcome.result().unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
            let site = error.location().unwrap();
            assert_eq!(site.function(), edge.function());
            assert_eq!(site.word_pc(), edge.word_pc());
            assert_eq!(site.image_id(), edge.image_id());
            let index = product
                .program()
                .functions
                .iter()
                .position(|body| &body.identity == edge.function())
                .unwrap();
            let id = FunctionRef::new(index);
            let body = product.function(id).unwrap();
            if mode == 3 {
                assert_eq!(body.role, BodyRole::Captured);
                assert_eq!(actor.call(saved, (3,)).unwrap(), 41);
            } else {
                assert_eq!(
                    body.identity.declaration.name(),
                    Some(["open", "closed", "nested"][mode as usize])
                );
            }
            let pc = edge.word_pc();
            let origin = product
                .for_loop_back_edge_origin(id, pc)
                .unwrap_or_else(|| {
                    &body
                        .debug
                        .origins
                        .iter()
                        .find(|entry| entry.pc as usize == pc)
                        .unwrap()
                        .origin
                });
            let Origin::Source { span, .. } = origin else {
                panic!("missing authored back edge")
            };
            let source = site.source().unwrap();
            assert_eq!(source.uri(), URI);
            assert_eq!(&source.span(), span);
            assert_eq!(actor.call(closed, (1, 1)).unwrap(), 22);
        }
    }
}
