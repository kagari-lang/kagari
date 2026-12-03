//! Single-thread identity representation probe, with separate allocation counting.
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity,
    definition::DefinitionId as DeclarationName,
    table::{DefinitionId, DefinitionTableBuilder},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    iter::once,
    mem::size_of,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Instant,
};

static COUNT: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

// SAFETY: every operation forwards its original layout/pointer to System.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: caller supplies a valid allocation layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: caller supplies the original allocation and layout.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNT.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: caller supplies the original allocation and valid new size.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn allocations(mut operation: impl FnMut()) -> usize {
    ALLOCATIONS.store(0, Ordering::Relaxed);
    COUNT.store(true, Ordering::Relaxed);
    operation();
    COUNT.store(false, Ordering::Relaxed);
    ALLOCATIONS.load(Ordering::Relaxed)
}

fn median_ns(mut operation: impl FnMut()) -> u128 {
    let mut samples = [0; 11];
    operation();
    for sample in &mut samples {
        let start = Instant::now();
        operation();
        *sample = start.elapsed().as_nanos();
    }
    samples.sort_unstable();
    samples[5]
}

fn main() {
    const COPIES: usize = 100_000;
    let name = DeclarationName::root(ModuleIdentity::single_file("game.kgr"))
        .unwrap()
        .child(DefinitionKind::Struct, "Player", 0)
        .unwrap()
        .child(DefinitionKind::Field, "hp", 0)
        .unwrap();
    let mut builder = DefinitionTableBuilder::new().unwrap();
    let id = builder.intern_name(&name).unwrap();
    let table = builder.freeze();
    assert_eq!(table.resolve(id).unwrap().to_name(), name);
    let shared = || {
        for _ in 0..COPIES {
            black_box(black_box(&name).clone());
        }
    };
    let scoped = || {
        for _ in 0..COPIES {
            black_box(*black_box(&id));
        }
    };
    let shared_allocations = allocations(shared);
    let scoped_allocations = allocations(scoped);
    let shared_ns = median_ns(shared);
    let scoped_ns = median_ns(scoped);
    println!(
        "{{\"copies\":{COPIES},\"shared_bytes\":{},\"scoped_bytes\":{},\"shared_allocations\":{shared_allocations},\"scoped_allocations\":{scoped_allocations},\"shared_median_ns\":{shared_ns},\"scoped_median_ns\":{scoped_ns}}}",
        size_of::<DeclarationName>(),
        size_of::<DefinitionId>(),
    );
    assert_eq!(scoped_allocations, 0);
    snapshot_append_probe(false);
    snapshot_append_probe(true);
}

fn snapshot_append_probe(retain_prefix: bool) {
    const DEFINITIONS: usize = 10_000;
    let names = (0..DEFINITIONS)
        .map(|index| format!("member{index}"))
        .collect::<Vec<_>>();
    let mut samples = [0; 11];
    let mut counted = 0;
    for sample in samples.iter_mut().map(Some).chain(once(None)) {
        let mut builder = DefinitionTableBuilder::new().unwrap();
        let root = builder
            .intern_root(&ModuleIdentity::single_file("snapshot.kgr"))
            .unwrap();
        for name in &names {
            builder
                .intern_child(root, DefinitionKind::Function, name, 0)
                .unwrap();
        }
        let prefix = retain_prefix.then(|| builder.freeze());
        let mut operation = || {
            builder
                .intern_child(root, DefinitionKind::Function, "member0", 1)
                .unwrap()
        };
        if let Some(sample) = sample {
            let start = Instant::now();
            black_box(operation());
            *sample = start.elapsed().as_nanos();
        } else {
            counted = allocations(|| {
                black_box(operation());
            });
        }
        if let Some(prefix) = prefix {
            assert_eq!(prefix.len(), DEFINITIONS + 1);
        }
    }
    samples.sort_unstable();
    println!(
        "snapshot_append: definitions={DEFINITIONS} retained_prefix={retain_prefix} allocations={counted} median_ns={} samples_ns={samples:?}",
        samples[5]
    );
}
