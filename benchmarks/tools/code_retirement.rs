//! Standalone ownership controls for architecture proposal 06. Run with rustc --test.
//! One unit per body; explicit serial order instead of locks. Native rows model
//! optional shortcuts only, not general entries, actual machine text or GC.

use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
};

const ENTRY: usize = 0;
const HELPER: usize = 1;
const NEIGHBOR: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Image(u64);

fn fresh_image() -> Image {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    Image(
        NEXT.try_update(Relaxed, Relaxed, |n| n.checked_add(1))
            .unwrap(),
    )
}

struct Descriptors {
    lineage: Image,
    image: Image,
    epoch: usize,
    fields: Box<[&'static str]>,
}

#[derive(Clone, Copy)]
enum Op {
    Return(i32),
    AddHelper(i32),
}

struct Unit {
    defining: Image,
    op: Op,
}

#[derive(Clone)]
struct Slot {
    introduction: Image,
    unit: Arc<Unit>,
}

struct Binding {
    lineage: Image,
    slot: usize,
    introduction: Image,
}

struct Revision {
    descriptors: Arc<Descriptors>,
    slots: Vec<Slot>,
}

struct Selection {
    unit: Arc<Unit>,
    descriptors: Arc<Descriptors>,
}

impl Revision {
    fn bind(&self, slot: usize) -> Binding {
        Binding {
            lineage: self.descriptors.lineage,
            slot,
            introduction: self.slots[slot].introduction,
        }
    }

    fn select(&self, name: &Binding) -> Option<Selection> {
        let slot = self.slots.get(name.slot)?;
        (name.lineage == self.descriptors.lineage && name.introduction == slot.introduction).then(
            || Selection {
                unit: slot.unit.clone(),
                descriptors: self.descriptors.clone(),
            },
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
struct StampedResult {
    value: i32,
    generation: usize,
}

impl Selection {
    fn run(self, turn: &Revision) -> StampedResult {
        assert_eq!(self.descriptors.lineage, turn.descriptors.lineage);
        let value = match self.unit.op {
            Op::Return(value) => value,
            Op::AddHelper(prefix) => {
                let Op::Return(value) = turn.slots[HELPER].unit.op else {
                    panic!("fixture helper must be a leaf")
                };
                prefix + value
            }
        };
        // The caller constructs the result after the ordinary helper returns.
        StampedResult {
            value,
            generation: self.descriptors.epoch,
        }
    }
}

struct Draft {
    base: Image,
    next: Revision,
}

impl Draft {
    fn write(&mut self, slot: usize, op: Op) {
        let defining = self.next.descriptors.image;
        let unit = Arc::new(Unit { defining, op });
        if slot == self.next.slots.len() {
            self.next.slots.push(Slot {
                introduction: defining,
                unit,
            });
        } else {
            self.next.slots[slot].unit = unit;
        }
    }
}

// Count a shared block exactly once, independently of directory membership.
struct Block {
    bytes: Box<[u8]>,
    live: Arc<AtomicUsize>,
}

impl Block {
    fn allocate(live: &Arc<AtomicUsize>) -> Arc<Self> {
        let bytes = vec![0; 8].into_boxed_slice();
        live.fetch_add(bytes.len(), Relaxed);
        Arc::new(Self {
            bytes,
            live: live.clone(),
        })
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        self.live.fetch_sub(self.bytes.len(), Relaxed);
    }
}

#[derive(Clone)]
struct Row {
    root: usize,
    unit: Weak<Unit>,
    folded: Option<usize>,
    block: Arc<Block>,
}

struct Job {
    destination: Image,
    row: Row,
}

struct Program {
    current: Arc<Revision>,
    rows: Vec<Row>,
}

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Stale,
    Cancelled,
}

impl Program {
    fn new() -> Self {
        let image = fresh_image();
        let slots = [Op::AddHelper(10), Op::Return(1), Op::Return(17)]
            .map(|op| Slot {
                introduction: image,
                unit: Arc::new(Unit {
                    defining: image,
                    op,
                }),
            })
            .into();
        let descriptors = Arc::new(Descriptors {
            lineage: image,
            image,
            epoch: 1,
            fields: Box::new(["payload"]),
        });
        Self {
            current: Arc::new(Revision { descriptors, slots }),
            rows: Vec::new(),
        }
    }

    fn prepare(&self) -> Draft {
        let old = &self.current.descriptors;
        Draft {
            base: old.image,
            next: Revision {
                descriptors: Arc::new(Descriptors {
                    lineage: old.lineage,
                    image: fresh_image(),
                    epoch: old.epoch.checked_add(1).unwrap(),
                    fields: old.fields.clone(),
                }),
                slots: self.current.slots.clone(),
            },
        }
    }

    fn publish(&mut self, draft: Draft, cancelled: bool) -> Result<(), Refusal> {
        if draft.base != self.current.descriptors.image {
            return Err(Refusal::Stale);
        }
        // Stage from the latest rows, not the snapshot at prepare. Scan this
        // tiny fixture rather than reproducing the runtime's reverse index.
        let unchanged =
            |i: usize| Arc::ptr_eq(&self.current.slots[i].unit, &draft.next.slots[i].unit);
        let mut rows = self.rows.clone();
        rows.retain(|row| unchanged(row.root) && row.folded.is_none_or(unchanged));
        if cancelled {
            return Err(Refusal::Cancelled);
        }
        self.current = Arc::new(draft.next);
        self.rows = rows;
        Ok(())
    }

    fn compile(&self, root: usize, folded: Option<usize>, block: &Arc<Block>) -> Job {
        Job {
            destination: self.current.descriptors.image,
            row: Row {
                root,
                unit: Arc::downgrade(&self.current.slots[root].unit),
                folded,
                block: block.clone(),
            },
        }
    }

    fn install(&mut self, job: Job) -> Result<(), Refusal> {
        if job.destination != self.current.descriptors.image {
            return Err(Refusal::Stale);
        }
        self.rows.push(job.row);
        Ok(())
    }
}

#[test]
fn queue_pins_only_the_selected_body_and_execution_environment() {
    let mut p = Program::new();
    let name = p.current.bind(ENTRY);
    let queued = p.current.select(&name).unwrap();
    let unit = Arc::downgrade(&queued.unit);
    let helper = Arc::downgrade(&p.current.slots[HELPER].unit);
    let frozen = p.current.clone();
    let revision = Arc::downgrade(&frozen);
    let mut patch = p.prepare();
    patch.write(ENTRY, Op::Return(100));
    patch.write(HELPER, Op::Return(32));
    p.publish(patch, false).unwrap();

    // Freezing both calls and retargeting both calls yield different wrong answers.
    assert_eq!(frozen.select(&name).unwrap().run(&frozen).value, 11);
    assert_eq!(p.current.select(&name).unwrap().run(&p.current).value, 100);
    drop(frozen);
    assert!(revision.upgrade().is_none());
    assert!(helper.upgrade().is_none());
    assert!(unit.upgrade().is_some());
    let result = queued.run(&p.current);
    assert_eq!((result.value, result.generation), (42, 1));
    assert!(unit.upgrade().is_none());
}

#[test]
fn defining_image_execution_generation_and_turn_can_all_differ() {
    let mut p = Program::new();
    let defining = p.current.descriptors.clone();
    let mut second = p.prepare();
    second.write(HELPER, Op::Return(2));
    p.publish(second, false).unwrap();
    let saved = p.current.select(&p.current.bind(ENTRY)).unwrap();
    let mut third = p.prepare();
    third.write(HELPER, Op::Return(32));
    p.publish(third, false).unwrap();
    assert_eq!(saved.unit.defining, defining.image);
    // Mutant: keep the exact code but substitute the adopted environment.
    let mutant = Selection {
        unit: saved.unit.clone(),
        descriptors: p.current.descriptors.clone(),
    };
    let result = saved.run(&p.current);
    assert_eq!(
        (
            defining.epoch,
            result.generation,
            p.current.descriptors.epoch,
            result.value
        ),
        (1, 2, 3, 42)
    );
    let wrong = mutant.run(&p.current);
    assert_eq!((wrong.value, wrong.generation), (42, 3));
    assert_ne!(wrong, result);
}

#[test]
fn metadata_survives_without_code_and_a_hidden_unit_edge_is_detectable() {
    for edits in [1, 16, 128] {
        for pin_code in [false, true] {
            let mut p = Program::new();
            let mut holders = Vec::new();
            let mut units = Vec::new();
            for _ in 0..edits {
                let old = &p.current;
                let unit = &old.slots[ENTRY].unit;
                units.push(Arc::downgrade(unit));
                // Negative control: simulate a metadata field smuggling a code lease.
                holders.push((
                    old.descriptors.clone(),
                    old.bind(ENTRY),
                    pin_code.then(|| unit.clone()),
                ));
                let mut patch = p.prepare();
                patch.write(ENTRY, Op::Return(100));
                p.publish(patch, false).unwrap();
            }
            for (i, (meta, name, _)) in holders.iter().enumerate() {
                assert_eq!(meta.epoch, i + 1);
                assert_eq!(meta.fields[0], "payload");
                assert_ne!(meta.image, p.current.descriptors.image);
                assert_eq!(
                    p.current.select(name).unwrap().unit.defining,
                    p.current.descriptors.image
                );
                assert_eq!(units[i].upgrade().is_some(), pin_code);
            }
            let last = Arc::downgrade(&p.current.slots[ENTRY].unit);
            drop(p);
            assert!(last.upgrade().is_none());
            let foreign = Program::new();
            for (meta, name, _) in &holders {
                assert_eq!(meta.fields[0], "payload");
                assert!(foreign.current.select(name).is_none());
            }
            drop(holders);
            assert!(units.iter().all(|unit| unit.upgrade().is_none()));
        }
    }
}

#[test]
fn rejected_drafts_expose_no_slots_or_code_and_cannot_name_the_winner() {
    let mut p = Program::new();
    let base = p.current.clone();
    let extra = base.slots.len();
    let mut aborted = p.prepare();
    aborted.write(extra, Op::Return(3));
    let discarded = Arc::downgrade(&aborted.next.slots[extra].unit);
    let rejected = aborted.next.bind(extra);
    assert_eq!(p.publish(aborted, true), Err(Refusal::Cancelled));
    assert!(Arc::ptr_eq(&base, &p.current));
    assert!(discarded.upgrade().is_none());
    assert!(p.current.select(&rejected).is_none());
    assert_eq!(
        p.publish(Program::new().prepare(), false),
        Err(Refusal::Stale)
    );

    let mut loser = p.prepare();
    let mut winner = p.prepare();
    loser.write(extra, Op::Return(5));
    winner.write(extra, Op::Return(7));
    let stale = loser.next.bind(extra);
    let valid = winner.next.bind(extra);
    assert_eq!(loser.next.descriptors.epoch, winner.next.descriptors.epoch);
    assert_eq!(stale.slot, valid.slot);
    p.publish(winner, false).unwrap();
    assert_eq!(p.publish(loser, false), Err(Refusal::Stale));
    assert!(p.current.select(&stale).is_none());
    assert!(p.current.select(&rejected).is_none());
    assert_eq!(p.current.select(&valid).unwrap().run(&p.current).value, 7);
}

#[test]
fn worker_first_invalidates_fold_but_refunds_only_after_last_reader() {
    let mut p = Program::new();
    let mut patch = p.prepare();
    patch.write(HELPER, Op::Return(32));
    let live = Arc::new(AtomicUsize::new(0));
    let block = Block::allocate(&live);
    p.install(p.compile(ENTRY, Some(HELPER), &block)).unwrap();
    p.install(p.compile(NEIGHBOR, None, &block)).unwrap();
    drop(block);
    let reader = p.rows.clone();
    assert!(Arc::ptr_eq(&reader[0].block, &reader[1].block));
    assert_eq!(live.load(Relaxed), 8);

    let mut aborted = p.prepare();
    aborted.write(HELPER, Op::Return(0));
    assert_eq!(p.publish(aborted, true), Err(Refusal::Cancelled));
    assert_eq!(p.rows.len(), 2);
    p.publish(patch, false).unwrap();
    assert_eq!(p.rows.len(), 1);
    assert_eq!(p.rows[0].root, NEIGHBOR);
    assert!(reader[0].unit.upgrade().is_some());
    let mut next = p.prepare();
    next.write(NEIGHBOR, Op::Return(19));
    p.publish(next, false).unwrap();
    assert!(p.rows.is_empty());
    assert!(reader[1].unit.upgrade().is_none());
    assert_eq!(live.load(Relaxed), 8);
    drop(reader);
    assert_eq!(live.load(Relaxed), 0);
}

#[test]
fn patch_first_rejects_late_work_even_when_its_input_unit_survives() {
    let mut p = Program::new();
    let live = Arc::new(AtomicUsize::new(0));
    let late = p.compile(NEIGHBOR, None, &Block::allocate(&live));
    let mut patch = p.prepare();
    patch.write(HELPER, Op::Return(32));
    p.publish(patch, false).unwrap();
    assert!(late.row.unit.upgrade().is_some());
    assert_eq!(p.install(late), Err(Refusal::Stale));
    assert!(p.rows.is_empty());
    assert_eq!(live.load(Relaxed), 0);
    p.install(p.compile(NEIGHBOR, None, &Block::allocate(&live)))
        .unwrap();
    assert_eq!(live.load(Relaxed), 8);
    drop(p);
    assert_eq!(live.load(Relaxed), 0);
}
