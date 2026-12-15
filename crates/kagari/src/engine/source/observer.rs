//! Request-local progress for one source compilation.

/// A compiler operation reached by a request, independent of workspace policy.
/// Parsing and HIR work can interleave across documents. They are reported once
/// after preparation releases the session, omitting wholly reused operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompileStage {
    Parsing,
    HirLowering,
    TypeChecking,
    MirOptimization,
    BytecodeEmission,
    /// The caller is linking a verified program with a runtime installation.
    Linking,
}

/// A borrowed progress sink. Shared observers can receive concurrent calls from
/// independent drivers. Callbacks run outside compiler and cache locks and are
/// never retained in a checked result, artifact or cache key.
pub trait CompileObserver: Sync {
    fn observe(&self, stage: CompileStage);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CompileResult,
        engine::source::{ArtifactOptions, SourceSession, driver::Driver, export},
        error::EmbeddingError,
    };
    use kagari_base::cancellation::CancellationToken;
    use kagari_source::source::SourceFile;
    use std::sync::Mutex;

    // A callback can reach its caller's thread-local session even though the
    // observer is Sync and the session itself cannot be shared across threads.
    thread_local! {
        static SESSION: SourceSession =
            SourceSession::core(Some("/"), &CancellationToken::default()).unwrap();
    }

    #[derive(Default)]
    struct Trace {
        stages: Mutex<Vec<CompileStage>>,
        cancel_optimization: Option<CancellationToken>,
    }

    impl CompileObserver for Trace {
        fn observe(&self, stage: CompileStage) {
            SESSION.with(|session| {
                assert!(session.analysis.try_borrow_mut().is_ok());
                assert!(session.sources.try_borrow_mut().is_ok());
            });
            self.stages.lock().unwrap().push(stage);
            if stage == CompileStage::MirOptimization
                && let Some(token) = &self.cancel_optimization
            {
                token.cancel();
            }
        }
    }

    #[test]
    fn observed_compilation_tracks_real_work_and_stops_on_cancellation() -> CompileResult<()> {
        let trace = Trace::default();
        let driver = Driver::new(Some(&trace));
        let cancel = CancellationToken::default();
        let analyze = || {
            let source = SourceFile::new(
                "memory:///add.kgr",
                include_str!("../../../tests/fixtures/sdk/add.kgr"),
            );
            SESSION.with(|session| driver.analyze_source(session, source, &cancel))
        };
        let analysis = analyze()?;
        let checked = driver.check(&analysis, &cancel)?;
        let options = ArtifactOptions::default();
        let lowered = driver.lower(&checked, &options.lowering)?;
        assert_eq!(
            *trace.stages.lock().unwrap(),
            [
                CompileStage::Parsing,
                CompileStage::HirLowering,
                CompileStage::TypeChecking,
                CompileStage::MirOptimization
            ]
        );
        trace.stages.lock().unwrap().clear();
        let observed = lowered.into_artifact(false)?.to_bytes(&cancel).unwrap();
        let plain = export(&checked, options)?.to_bytes(&cancel).unwrap();
        assert_eq!(observed, plain);
        let reused = analyze()?;
        assert_eq!(reused.root(), analysis.root());
        assert_eq!(
            *trace.stages.lock().unwrap(),
            [CompileStage::BytecodeEmission]
        );

        let options = ArtifactOptions::default();
        let stopping = Trace {
            cancel_optimization: Some(options.lowering.cancel.clone()),
            ..Default::default()
        };
        let driver = Driver::new(Some(&stopping));
        assert!(matches!(
            driver.prepare(&checked, &options.lowering),
            Err(EmbeddingError::Cancelled)
        ));
        assert_eq!(
            *stopping.stages.lock().unwrap(),
            [CompileStage::MirOptimization]
        );
        Ok(())
    }
}
