//! Exercise native placement and fallback with a backend declining
//! every entry. Observe when the uninstalled image releases its owner.
use crate::{
    code::{Bindings, LinkError, Published, tests::verify},
    compact::jit::{JitMode, JitPreparation, JitPreparationConfig, JitPreparationError},
    native::bundled::CompactProviders,
};
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_program,
    },
};
use kagari_core_source::{ALLOC_PACKAGE_ID, CORE_PACKAGE_ID, include_foundation};
use kagari_exec::{
    abi::native::NativeCodeOwner,
    jit::{JitBody, JitImage, JitTargets},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(crate) struct ProjectionOnly(pub(crate) Arc<AtomicBool>);

#[derive(Debug)]
struct ReleaseHook(Arc<AtomicBool>);

impl NativeCodeOwner for ReleaseHook {}

impl Drop for ReleaseHook {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

// SAFETY: the table preserves the complete wire order and has no machine entries.
unsafe impl JitPreparation for ProjectionOnly {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _targets: JitTargets,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let entries = bodies.iter().map(|_| None).collect();
        let owner = Arc::new(ReleaseHook(Arc::clone(&self.0)));
        // SAFETY: no executable addresses or dependencies are installed.
        Ok(unsafe { JitImage::new(entries, owner) })
    }
}

pub(crate) fn link_projected(
    product: kagari_bytecode::verify::VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<Published, LinkError> {
    let config =
        JitPreparationConfig::new(JitMode::Eager, Arc::new(ProjectionOnly::default()), false);
    Published::link_initial(product, Bindings::default(), &config, cancel)
}

#[derive(Default)]
struct CaptureGuards(Mutex<Vec<Option<bool>>>);

// SAFETY: returns no machine entries and retains no pointers past `prepare`.
unsafe impl JitPreparation for CaptureGuards {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _targets: JitTargets,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let flags = bodies
            .iter()
            .map(|body| body.as_ref().map(|body| body.ssa.may_guard))
            .collect();
        *self.0.lock().unwrap() = flags;
        let entries = bodies.iter().map(|_| None).collect();
        // SAFETY: no executable entries are installed.
        Ok(unsafe { JitImage::new(entries, Arc::new(ReleaseHook(Arc::default()))) })
    }
}

#[test]
fn specialize_narrows_may_guard_to_guard_natives_and_interfaces() {
    let source = r#"
use alloc::buffer::Guard;

pub trait Reader {
    fn read(self) -> i32;
}

struct Boxed {
    val value: i32,
}

impl Reader for Boxed {
    fn read(self) -> i32 {
        self.value
    }
}

pub fn pure_len(items: [i32]) -> u64 {
    items.len()
}

pub fn uses_guard(guard: Guard) {
    guard.probe();
}

pub fn uses_interface(reader: Reader) -> i32 {
    reader.read()
}
"#;
    let cancel = CancellationToken::default();
    let main = Arc::new(SourceFile::new("compact-may-guard.kgr", source));
    let root = main.id();
    let sources = include_foundation(SourceSnapshot::single_file(main), &cancel).unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let platform = [CORE_PACKAGE_ID, ALLOC_PACKAGE_ID]
        .map(PackageId::new)
        .into();
    let input = CheckedCompilation::from_program(&checked, &cancel)
        .unwrap()
        .with_bundled_platform(&platform);
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    let compact = compact_emit::emit(&mir, &cancel).unwrap();
    let find = |name: &str| {
        compact
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap()
    };
    let pure_len = find("pure_len");
    let uses_guard = find("uses_guard");
    let uses_interface = find("uses_interface");
    let capture = Arc::new(CaptureGuards::default());
    let bindings = Bindings {
        native: Some(Arc::new(
            CompactProviders::core(&cancel).unwrap().into_native(),
        )),
        ..Bindings::default()
    };
    let config = JitPreparationConfig::new(JitMode::Eager, capture.clone(), false);
    Published::link_initial(verify(compact), bindings, &config, &cancel).unwrap();
    let flags = capture.0.lock().unwrap();
    assert_eq!(flags[pure_len], Some(false));
    assert_eq!(flags[uses_guard], Some(true));
    assert_eq!(flags[uses_interface], Some(true));
}
