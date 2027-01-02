//! One atomically replaced delivery per SDK cache scope. A separate ownership
//! marker allows repairing truncated bytes without adopting a caller's file.

use crate::{Error, Result as SdkResult};
use blake3::{Hash, Hasher};
use kagari_base::cancellation::CancellationToken;
use kagari_package::storage::{Error as StoreError, Store, directory, file, publication::Staged};
use kagari_sema::db::persistence::BodySession;
use std::{
    fs::File,
    io::{self, ErrorKind, Read, Seek},
    iter,
    path::{Path, PathBuf},
};

const DELIVERY: &str = "delivery.bin";
const OWNER: &str = "owner";
// Seal, exact input identity, delivery length and previous generation seal.
const HEADER_BYTES: u64 = 32 + 32 + 8 + 32;

pub(super) struct Ticket {
    store: Store,
    directory: PathBuf,
    scope: [u8; 32],
    predecessor: Option<Hash>,
    pub(super) previous: Option<Vec<u8>>,
    pub(super) history: Vec<Vec<u8>>,
}

impl Ticket {
    pub(super) fn open(
        root: &Path,
        scope: [u8; 32],
        exact: [u8; 32],
        cancel: &CancellationToken,
    ) -> SdkResult<Option<Self>> {
        cancel.check()?;
        optional(|| {
            let store = Store::open(root, true)?.expect("create requested");
            let directory = store
                .root()
                .join("sdk")
                .join(Hash::from_bytes(scope).to_hex().as_str());
            let _reader = store.try_read(cancel)?;
            let mut ticket = Self {
                store,
                directory,
                scope,
                predecessor: None,
                previous: None,
                history: Vec::new(),
            };
            if let Some((seal, mut input)) = ticket.current(false)? {
                ticket.predecessor = Some(seal);
                ticket.read(seal, &mut input, exact, cancel)?;
            }
            Ok(ticket)
        })
    }

    // A stale delivery can be skipped without reading its packages. Exact
    // hits need no query bytes. BodySession checks each hint's own seal and
    // compilation domain, independently of the delivery checksum.
    fn read(
        &mut self,
        seal: Hash,
        input: &mut File,
        exact: [u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), StoreError> {
        let mut identity = [0; 32];
        let mut len = [0; 8];
        let path = self.directory.join(DELIVERY);
        let mut prior = [0; 32];
        if !read_header(input, &path, &mut identity)?
            || !read_header(input, &path, &mut len)?
            || !read_header(input, &path, &mut prior)?
        {
            return Ok(());
        }
        let size = u64::from_le_bytes(len);
        let total = input
            .metadata()
            .map_err(|error| access(&path, error))?
            .len();
        if size > total.saturating_sub(HEADER_BYTES) {
            return Ok(());
        }
        if identity == exact {
            let mut checksum = self.checksum(&identity, &len, &prior);
            let Some(data) = read_frame(input, &path, size, cancel, |chunk| {
                checksum.update(chunk);
            })?
            else {
                return Ok(());
            };
            if checksum.finalize() == seal {
                self.previous = Some(data);
                return Ok(());
            }
        } else {
            let Ok(offset) = i64::try_from(size) else {
                return Ok(());
            };
            input
                .seek_relative(offset)
                .map_err(|error| access(&path, error))?;
        }
        for _ in 0..2 {
            let mut size = [0; 4];
            if !read_header(input, &path, &mut size)? {
                break;
            }
            let bytes = u32::from_le_bytes(size);
            if bytes == 0 || bytes as usize > BodySession::MAX_LAYER_BYTES {
                break;
            }
            let Some(frame) = read_frame(input, &path, u64::from(bytes), cancel, |_| {})? else {
                break;
            };
            self.history.push(frame);
        }
        Ok(())
    }

    fn checksum(&self, identity: &[u8; 32], len: &[u8; 8], prior: &[u8; 32]) -> Hasher {
        let mut checksum = Hasher::new();
        checksum.update(&self.scope);
        checksum.update(identity);
        checksum.update(len);
        checksum.update(prior);
        checksum
    }

    /// The writer must still see the same committed generation under the
    /// exclusive lock. Stale candidates remain usable by their own callers.
    pub(super) fn publish(
        self,
        identity: [u8; 32],
        parts: &[&[u8]],
        query: &[u8],
        cancel: &CancellationToken,
    ) -> SdkResult<()> {
        optional(|| {
            let Some(size) = parts
                .iter()
                .try_fold(0u64, |size, part| size.checked_add(part.len() as u64))
            else {
                return Ok(());
            };
            let len = size.to_le_bytes();
            // A -> B -> A must invalidate an outstanding writer for the
            // first A even if the last delivery contains identical bytes.
            let prior = self.predecessor.as_ref().map_or(&[0; 32], Hash::as_bytes);
            let mut checksum = self.checksum(&identity, &len, prior);
            for chunk in parts.iter().flat_map(|part| part.chunks(64 * 1024)) {
                check(cancel)?;
                checksum.update(chunk);
            }
            let seal = checksum.finalize();
            let mut frames: Vec<&[u8]> = Vec::new();
            if frames
                .try_reserve_exact(parts.len().saturating_add(8))
                .is_err()
            {
                return Ok(());
            }
            frames.push(seal.as_bytes());
            frames.push(&identity);
            frames.push(&len);
            frames.push(prior);
            frames.extend_from_slice(parts);

            let mut lengths = [[0; 4]; 2];
            let current = iter::once(query)
                .filter(|q| !q.is_empty() && q.len() <= BodySession::MAX_LAYER_BYTES);
            let prior = self
                .history
                .iter()
                .map(Vec::as_slice)
                .filter(|q| *q != query);
            for (prefix, frame) in lengths.iter_mut().zip(current.chain(prior)) {
                *prefix = (frame.len() as u32).to_le_bytes();
                frames.push(prefix);
                frames.push(frame);
            }
            let _writer = self.store.try_write(cancel)?;
            let observed = self.current(true)?.map(|(seal, _)| seal);
            if self.predecessor == observed {
                let path = self.directory.join(DELIVERY);
                let staged = Staged::write_parts(&path, &frames, cancel)?;
                check(cancel)?;
                staged.replace(&path)?;
            }
            Ok(())
        })?;
        Ok(())
    }

    // Only the lock holder may validate or claim this directory. Separate
    // the marker from the checksum so corrupted generations are replaceable.
    fn current(&self, create: bool) -> Result<Option<(Hash, File)>, StoreError> {
        if !directory(&self.directory, create)? {
            return Ok(None);
        }
        let path = self.directory.join(DELIVERY);
        let exists = file(&path)?;
        let owner = self.directory.join(OWNER);
        if file(&owner)? {
            let mut input = File::open(&owner).map_err(|error| access(&owner, error))?;
            let mut scope = [0; 32];
            if input
                .metadata()
                .map_err(|error| access(&owner, error))?
                .len()
                != 32
                || !read_header(&mut input, &owner, &mut scope)?
                || scope != self.scope
            {
                return Err(StoreError::Invalid {
                    path: owner,
                    message: "SDK cache owner mismatch",
                });
            }
        } else if exists {
            return Err(StoreError::Invalid {
                path,
                message: "unowned SDK cache delivery",
            });
        } else if create {
            Staged::write(&owner, &self.scope)?.replace(&owner)?;
        }
        if !exists {
            return Ok(None);
        }
        let mut input = File::open(&path).map_err(|error| access(&path, error))?;
        let mut seal = [0; 32];
        if !read_header(&mut input, &path, &mut seal)? {
            return Ok(None);
        }
        Ok(Some((Hash::from_bytes(seal), input)))
    }
}

fn read_frame(
    input: &mut File,
    path: &Path,
    size: u64,
    cancel: &CancellationToken,
    mut visit: impl FnMut(&[u8]),
) -> Result<Option<Vec<u8>>, StoreError> {
    let mut input = input.take(size);
    let mut data = Vec::new();
    let mut chunk = [0; 16 * 1024];
    while input.limit() != 0 {
        check(cancel)?;
        let len = input
            .read(&mut chunk)
            .map_err(|error| access(path, error))?;
        if len == 0 || data.try_reserve(len).is_err() {
            return Ok(None);
        }
        data.extend_from_slice(&chunk[..len]);
        visit(&chunk[..len]);
    }
    Ok(Some(data))
}

fn read_header(input: &mut File, path: &Path, buffer: &mut [u8]) -> Result<bool, StoreError> {
    match input.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(access(path, error)),
    }
}

fn access(path: &Path, source: io::Error) -> StoreError {
    StoreError::Access {
        path: path.to_owned(),
        source,
    }
}

fn check(cancel: &CancellationToken) -> Result<(), StoreError> {
    cancel.check().map_err(|_| StoreError::Cancelled)
}

fn optional<T>(operation: impl FnOnce() -> Result<T, StoreError>) -> SdkResult<Option<T>> {
    match operation() {
        Ok(value) => Ok(Some(value)),
        Err(error @ StoreError::Invalid { .. }) => Err(Error::Configuration(error.to_string())),
        Err(StoreError::Cancelled) => Err(Error::Cancelled),
        Err(StoreError::Busy | StoreError::Access { .. } | StoreError::Write { .. }) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ArtifactInput, DriveStatus, Engine, Runtime,
        engine::{
            packages::PackageBuildInput,
            source::{ArtifactOptions, cache::Request, driver::Driver, replay::SourceState},
        },
    };
    use kagari_bytecode::artifact::AdmissionMode;
    #[cfg(feature = "debugger")]
    use kagari_bytecode::program::Origin;
    use kagari_mir::passes::OptLevel;
    use kagari_package::{modules::VirtualSources, project::ProjectInputs};
    #[cfg(feature = "debugger")]
    use kagari_runtime::debugger::{
        Breakpoint, DebugCommand, DebugError, DebugEvent, FrameOrigin, InspectQuery, InspectReply,
        Page,
    };
    use rstest::rstest;
    use std::{fs, process};
    #[cfg(feature = "debugger")]
    use std::{ops::Range, thread};

    fn store_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target")
            .join(format!("sdk-store-{}-{}", process::id(), fastrand::u64(..)))
    }

    fn run_observed(
        mut actor: Runtime,
        mode: AdmissionMode,
        visible: bool,
        cancel: &CancellationToken,
    ) {
        let task = actor.start_entry_with_cancel(cancel).unwrap();
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        let mut observed = false;
        let mut watched = false;
        #[cfg(feature = "debugger")]
        let mut boundary = None;
        let status = actor
            .drive_observed(&mut |point| {
                assert!(point.is_for(task.debug_target()));
                assert!(point.resolve_origin(0, &cancelled).is_err());
                let origin = point.resolve_origin(0, cancel).unwrap();
                observed |= origin.is_some();
                if mode == AdmissionMode::Execution {
                    assert!(point.site(0).unwrap().origin.is_none());
                } else {
                    assert_eq!(origin, point.site(0).unwrap().origin);
                }
                #[cfg(feature = "debugger")]
                let source = match origin {
                    Some(Origin::Source { file, span }) => {
                        let site = point.site(0).unwrap();
                        let at = Breakpoint {
                            image_id: site.image_id,
                            body_index: site.body_index(),
                            pc: site.pc,
                        };
                        Some((at, *file, span.clone()))
                    }
                    _ => None,
                };
                let score = point.watch(0, "score").unwrap();
                #[cfg(feature = "debugger")]
                if source.is_some() && (!visible || score.ty().is_some()) {
                    boundary = source;
                }
                if score.ty().is_some() {
                    assert_eq!(score.scalar::<i32>(), Some(40));
                    watched = true;
                }
            })
            .unwrap();
        assert_eq!(status, DriveStatus::Idle);
        assert!(observed);
        assert_eq!(watched, visible);
        assert_eq!(
            task.outcome().unwrap().result().unwrap().scalar::<i32>(),
            Some(42)
        );
        #[cfg(feature = "debugger")]
        run_stopped(actor, boundary.expect("source boundary"), visible);
    }

    #[cfg(feature = "debugger")]
    fn run_stopped(mut actor: Runtime, boundary: (Breakpoint, u32, Range<u32>), visible: bool) {
        let (at, file, span) = boundary;
        let endpoint = actor.listen_debugger();
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint
            .send(DebugCommand::SetBreakpoints(vec![at]))
            .unwrap();
        let worker = thread::spawn(move || actor.run_entry().unwrap().scalar::<i32>());
        let DebugEvent::Stopped { id, site, .. } = endpoint.recv().unwrap() else {
            panic!("expected a breakpoint");
        };
        assert_eq!(site, at);
        let page = Page { start: 0, count: 1 };
        let InspectReply::Stack { frames, .. } =
            endpoint.inspect(id, InspectQuery::Stack(page)).unwrap()
        else {
            panic!("missing stack");
        };
        assert_eq!(frames[0].site, at);
        assert!(
            matches!(&frames[0].origin, Some(FrameOrigin::Source { file: f, span: s, .. }) if *f == file && *s == span)
        );
        let InspectReply::Variables { total, variables } = endpoint
            .inspect(id, InspectQuery::Locals { depth: 0, page })
            .unwrap()
        else {
            panic!("missing locals");
        };
        assert_eq!(total, usize::from(visible));
        let score = endpoint.inspect(
            id,
            InspectQuery::Evaluate {
                depth: 0,
                expression: "score".into(),
            },
        );
        if visible {
            assert_eq!(variables[0].name, "score");
            assert_eq!(variables[0].value, "40");
            assert!(matches!(score, Ok(InspectReply::Evaluated(v)) if v == "40"));
        } else {
            assert!(variables.is_empty());
            assert!(
                matches!(score, Err(DebugError::Evaluation(e)) if e == "unknown or unavailable local")
            );
        }
        endpoint.send(DebugCommand::Continue(id)).unwrap();
        assert_eq!(worker.join().unwrap(), Some(42));
    }

    #[rstest]
    #[case::execution_first(false)]
    #[case::debuggable_first(true)]
    fn cached_delivery_isolates_optimization_and_admission(#[case] reverse: bool) {
        let root = store_root();
        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .with_compile_cache_dir(&root)
            .build()
            .unwrap();
        let session = engine.source_session(Some("/")).unwrap();
        let sources = VirtualSources::new(
            [
                (
                    "Kagari.toml".into(),
                    "[package]\nname='game'\nversion='1.0.0'".into(),
                ),
                (
                    "src/lib.kgr".into(),
                    include_str!("../../../../tests/fixtures/sdk/cache-watch.kgr").into(),
                ),
            ],
            &cancel,
        )
        .unwrap()
        .with_source_id("cache-watch")
        .unwrap();
        let project = ProjectInputs::load(&sources, "", &Default::default(), &cancel).unwrap();
        let inputs = project.programs().values().next().unwrap();
        let capture = PackageBuildInput::capture(&session, inputs, &cancel).unwrap();
        let compile = |level| {
            let mut options = ArtifactOptions::default();
            options.lowering.optimization.level = level;
            let artifact = Driver::default()
                .build_package(&session, inputs, options, None)
                .unwrap()
                .into_artifact();
            let bytes = artifact.to_bytes(&cancel).unwrap();
            (level, artifact, bytes)
        };
        let release = compile(OptLevel::Release);
        let debug = compile(OptLevel::Debug);
        let mut cases = [
            (&release, AdmissionMode::Execution),
            (&debug, AdmissionMode::Execution),
            (&release, AdmissionMode::Debuggable),
            (&debug, AdmissionMode::Debuggable),
        ];
        if reverse {
            cases.reverse();
        }
        let open = |level, mode| {
            let mut options = ArtifactOptions::default();
            options.lowering.optimization.level = level;
            Request::open(&engine.0.cache, &options, &root, &session, &capture, mode)
                .unwrap()
                .unwrap()
        };
        let mut installed = Vec::new();
        for ((level, artifact, bytes), mode) in cases {
            let mut request = open(*level, mode);
            assert!(request.load(&cancel).is_none());
            let input = ArtifactInput::bytes(bytes);
            let input = if mode == AdmissionMode::Debuggable {
                input.debuggable()
            } else {
                input
            };
            let program = engine.load(input).unwrap();
            let visible = *level == OptLevel::Debug && mode == AdmissionMode::Debuggable;
            run_observed(program.actor(), mode, visible, &cancel);
            installed.push((program, visible));
            request.refresh(artifact, &cancel).unwrap();
        }
        for (((level, _, _), mode), (program, visible)) in cases.into_iter().zip(installed) {
            let mut request = open(*level, mode);
            let cached = request.load(&cancel).expect("independent warm delivery");
            assert_eq!(
                cached.diagnostics_preserved(),
                mode == AdmissionMode::Debuggable
            );
            let linked = engine.0.engine.link(cached, &cancel).unwrap();
            run_observed(linked.runtime(Default::default()), mode, visible, &cancel);
            run_observed(program.actor(), mode, visible, &cancel);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn misses_rotate_two_hint_frames_and_hits_ignore_a_truncated_history() -> SdkResult<()> {
        let root = store_root();
        let cancel = CancellationToken::default();
        let open = |exact| Ticket::open(&root, [1; 32], [exact; 32], &cancel).map(Option::unwrap);
        open(2)?.publish([2; 32], &[b"first"], b"q1", &cancel)?;
        let second = open(3)?;
        assert!(second.previous.is_none());
        assert_eq!(second.history, [b"q1".to_vec()]);
        second.publish([3; 32], &[b"second"], b"q2", &cancel)?;
        open(4)?.publish([4; 32], &[b"third"], b"q3", &cancel)?;
        let next = open(5)?;
        assert_eq!(next.history, [b"q3".to_vec(), b"q2".to_vec()]);
        let path = next.directory.join(DELIVERY);
        let mut damaged = fs::read(&path)?;
        damaged.pop();
        fs::write(&path, &damaged)?;
        let hit = open(4)?;
        assert_eq!(hit.previous.as_deref(), Some(b"third".as_slice()));
        assert!(hit.history.is_empty());
        assert_eq!(open(5)?.history, [b"q3".to_vec()]);

        // An overflowing seek would turn a recoverable miss into an I/O
        // bypass, preventing this package from ever repairing its store.
        damaged[64..72].copy_from_slice(&i64::MAX.to_le_bytes());
        fs::write(&path, damaged)?;
        let repair = open(5)?;
        assert!(repair.history.is_empty());
        repair.publish([5; 32], &[b"next"], b"q4", &cancel)?;
        assert_eq!(open(5)?.previous, Some(b"next".to_vec()));
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn cached_loose_repairs_corrupt_deliveries_but_rejects_an_invalid_owner() -> SdkResult<()> {
        let root = store_root();
        fs::create_dir_all(&root)?;
        let file = root.join("plugin.kgr");
        fs::write(
            &file,
            include_str!("../../../../tests/fixtures/sdk/cache-watch.kgr"),
        )?;
        let cache = root.join("cache");
        let engine = Engine::builder().with_compile_cache_dir(&cache).build()?;
        let compile = || engine.compile_file(&file);
        compile()?;
        let directory = fs::read_dir(cache.join("sdk"))?.next().unwrap()?.path();
        let path = directory.join(DELIVERY);
        fs::write(&path, b"truncated")?;
        let rebuilt = compile()?;
        assert_eq!(rebuilt.actor().run_entry()?.scalar::<i32>(), Some(42));
        assert!(matches!(
            rebuilt.into_replay_parts().1,
            Some(SourceState::Checked(_))
        ));
        assert!(matches!(
            compile()?.into_replay_parts().1,
            Some(SourceState::Captured(_))
        ));
        let repaired = fs::read(&path)?;
        fs::write(directory.join(OWNER), [0; 32])?;
        assert!(
            matches!(compile(), Err(Error::Configuration(message)) if message.contains("owner mismatch"))
        );
        assert_eq!(fs::read(&path)?, repaired);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn only_the_current_owned_delivery_can_be_replaced() -> SdkResult<()> {
        let root = store_root();
        let cancel = CancellationToken::default();
        let open = || Ticket::open(&root, [1; 32], [2; 32], &cancel).map(Option::unwrap);
        let stale = open()?;
        let first = open()?;
        let path = first.directory.join(DELIVERY);
        let owner = first.directory.join(OWNER);
        first.publish([2; 32], &[b"one", b"two"], &[], &cancel)?;
        stale.publish([3; 32], &[b"late"], &[], &cancel)?;
        let good = open()?;
        assert_eq!(good.previous, Some(b"onetwo".to_vec()));

        let stale = open()?;
        open()?.publish([3; 32], &[b"second"], &[], &cancel)?;
        open()?.publish([2; 32], &[b"onetwo"], &[], &cancel)?;
        stale.publish([4; 32], &[b"obsolete"], &[], &cancel)?;
        assert_eq!(open()?.previous, Some(b"onetwo".to_vec()));

        let busy = good.store.write(&cancel).unwrap();
        assert!(Ticket::open(&root, [1; 32], [2; 32], &cancel)?.is_none());
        drop(busy);
        let stopped = CancellationToken::default();
        stopped.cancel();
        assert!(matches!(
            good.publish([4; 32], &[b"new"], &[], &stopped),
            Err(Error::Cancelled)
        ));
        assert_eq!(open()?.previous, Some(b"onetwo".to_vec()));

        let mut damaged = fs::read(&path)?;
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(&path, damaged)?;
        let repair = open()?;
        assert!(repair.previous.is_none());
        repair.publish([2; 32], &[b"fixed"], &[], &cancel)?;
        assert_eq!(open()?.previous, Some(b"fixed".to_vec()));

        let candidate = open()?;
        fs::remove_file(owner)?;
        let original = fs::read(&path)?;
        assert!(matches!(
            candidate.publish([5; 32], &[b"unowned"], &[], &cancel),
            Err(Error::Configuration(_))
        ));
        assert_eq!(fs::read(path)?, original);
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
