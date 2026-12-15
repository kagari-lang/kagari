//! Compare per-position calls and one snapshot plus an ordered command batch.

use std::{cell::Cell, time::Instant};

use kagari::{Engine, Executable, HostType, KagariValue, Result};

use super::sample;

#[derive(Clone, Copy, Debug, PartialEq, KagariValue)]
struct Position {
    slot: i32,
    generation: i32,
    x: i32,
    y: i32,
}

#[derive(HostType)]
struct World {
    #[kagari(skip)]
    positions: Vec<Position>,
    #[kagari(skip)]
    committed: Vec<i32>,
    #[kagari(skip)]
    recycle: Option<i32>,
    #[kagari(skip)]
    reads: Cell<i32>,
    #[kagari(skip)]
    writes: i32,
}

impl World {
    fn new(rows: i32, recycle: Option<i32>) -> Self {
        Self {
            positions: (0..rows)
                .map(|slot| Position {
                    slot,
                    generation: 1,
                    x: 10 * slot,
                    y: -slot,
                })
                .collect(),
            committed: Vec::with_capacity(rows as usize),
            recycle,
            reads: Cell::new(0),
            writes: 0,
        }
    }

    fn apply(&mut self, command: Position) -> bool {
        let Some(current) = self.positions.get_mut(command.slot as usize) else {
            return false;
        };
        // The failure probe replaces one entity between read and commit.
        if self.recycle == Some(command.slot) {
            current.generation += 1;
            current.x = -100;
            current.y = -200;
            self.recycle = None;
        }
        if command.generation != current.generation {
            return false;
        }
        *current = command;
        self.committed.push(command.slot);
        true
    }

    fn check(&self, rows: i32, stale: Option<i32>, applied: i32, batch: bool) {
        let prefix = stale.unwrap_or(rows);
        assert_eq!(applied, prefix);
        assert!(self.committed.iter().copied().eq(0..prefix));
        let calls = if batch {
            1
        } else {
            stale.map_or(rows, |slot| slot + 1)
        };
        assert_eq!((self.reads.get(), self.writes), (calls, calls));
        for slot in 0..rows {
            let (generation, x, y) = if slot < prefix {
                (1, 9 * slot + 7, -10 * slot - 7)
            } else if stale == Some(slot) {
                (2, -100, -200)
            } else {
                (1, 10 * slot, -slot)
            };
            assert_eq!(
                self.positions[slot as usize],
                Position {
                    slot,
                    generation,
                    x,
                    y
                }
            );
        }
    }
}

pub(super) fn run() -> Result<()> {
    let start = Instant::now();
    let engine = Engine::builder()
        .module("game", |m| {
            m.host_type::<World>()?;
            m.value_type::<Position>()?;
            m.method("World", "position", |world: &World, slot: i32| {
                world.reads.set(world.reads.get() + 1);
                world.positions[slot as usize]
            })?;
            m.method(
                "World",
                "set_position",
                |world: &mut World, command: Position| {
                    world.writes += 1;
                    world.apply(command)
                },
            )?;
            m.method("World", "query_nearby", |world: &World, count: i32| {
                world.reads.set(world.reads.get() + 1);
                world.positions[..count as usize].to_vec()
            })?;
            m.method(
                "World",
                "apply_commands",
                |world: &mut World, commands: Vec<Position>| {
                    world.writes += 1;
                    for command in commands {
                        if !world.apply(command) {
                            break;
                        }
                    }
                    world.committed.len() as i32
                },
            )
        })?
        .build()?;
    let program = engine.compile(include_str!("world.kgr"))?;
    println!(
        "world_setup,install_compile_ns={}",
        start.elapsed().as_nanos()
    );
    for (name, batch) in [("world_single", false), ("world_batch", true)] {
        let update = program.bind_scoped::<World, (i32,), i32>(name)?;
        let mut probe = World::new(4, Some(2));
        let applied = program.actor().scope_host(&update, &mut probe, (4,))?;
        probe.check(4, Some(2), applied, batch);

        for rows in [1, 128] {
            let label = format!("{name},rows={rows}");
            let mut actor = program.actor();
            let (world, _) = sample(
                &label,
                || {
                    let mut world = World::new(rows, None);
                    let applied = actor.scope_host(&update, &mut world, (rows,)).unwrap();
                    (world, applied)
                },
                |(world, applied)| world.check(rows, None, *applied, batch),
            );
            assert_eq!((actor.jit_entries(), actor.aot_entries()), (0, 0));
            let host_calls = world.reads.get() + world.writes;
            println!("{label},scope_host_calls=1,host_calls={host_calls}");
        }
    }
    Ok(())
}
