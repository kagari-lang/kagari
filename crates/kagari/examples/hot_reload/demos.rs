//! Tick eight actors per installation while the host publishes each edit.
use super::{Game, engine};
use kagari::{Executable, Result, SharedProgram};
use std::{
    fs,
    path::Path,
    slice,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
};

struct Player {
    command: Sender<Option<i32>>,
    progress: Receiver<i32>,
}

fn play(
    program: &SharedProgram,
    eager: bool,
    id: i32,
    command: Receiver<Option<i32>>,
    progress: Sender<i32>,
) -> Result<()> {
    let mut actor = program.actor();
    actor.call(program.bind::<(i32,), ()>("save")?, (id,))?;
    let tick = program.bind::<(), i32>("tick")?;
    let visits = program.bind::<(), i32>("visits")?;
    let score = program.bind::<(), i32>("score")?;
    let seed = id * 100 + 42;
    let mut current = 42;
    let mut calls = 0;
    while let Ok(Some(next)) = command.recv() {
        let entries = actor.jit_entries();
        assert_eq!(actor.call(tick, ())?, seed + current);
        calls += 1;
        progress.send(0).unwrap();
        let mut ticks = 0;
        loop {
            match command.try_recv() {
                Ok(None) => break,
                Ok(Some(_)) => panic!("overlapping edits"),
                Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => {}
            }
            // A turn may straddle the switch. After observing the new result
            // this actor can never return to the preceding implementation.
            let value = actor.call(tick, ())?;
            if value == seed + next {
                current = next;
            }
            assert_eq!(value, seed + current);
            ticks += 1;
        }
        assert_eq!(actor.call(tick, ())?, seed + next);
        assert_eq!(actor.jit_entries() > entries, eager);
        calls += ticks + 1;
        assert_eq!(actor.call(visits, ())?, calls);
        assert_eq!(actor.call(score, ())?, 10);
        current = next;
        progress.send(ticks).unwrap();
    }
    Ok(())
}

pub(super) fn run(mode: &str, route: &str, rounds: usize) -> Result<()> {
    let modes = if mode == "parallel" {
        &["vm", "eager"][..]
    } else {
        slice::from_ref(&mode)
    };
    let mut programs = Vec::new();
    for &name in modes {
        programs.push(engine(name)?.compile_package("Kagari.toml")?.into_shared());
    }
    thread::scope(|scope| {
        let mut teams = Vec::new();
        for (&name, program) in modes.iter().zip(&programs) {
            let mut players = Vec::new();
            for id in 0..8 {
                let (command, rx) = mpsc::channel();
                let (tx, progress) = mpsc::channel();
                scope.spawn(move || play(program, name == "eager", id, rx, tx).unwrap());
                players.push(Player { command, progress });
            }
            teams.push(players);
        }
        for round in 0..rounds {
            let forward = round % 2 == 0;
            let last = if forward { 45 } else { 42 };
            for (edit, expected) in [
                ("shader", if forward { 43 } else { 44 }),
                ("rules", last),
                ("signature", last),
            ] {
                let reject = edit == "signature";
                let file = Path::new("src").join(format!("{edit}.kgr"));
                let patch = if reject {
                    String::from("invalid.kgr")
                } else {
                    format!("{edit}-{}.kgr", usize::from(forward))
                };
                let text = fs::read_to_string(patch)?;
                if route == "package" {
                    fs::write(&file, &text)?;
                }
                for player in teams.iter().flatten() {
                    player.command.send(Some(expected)).unwrap();
                }
                for player in teams.iter().flatten() {
                    assert_eq!(player.progress.recv().unwrap(), 0);
                }
                let publish = |p| Game::edit(p, route, &file, &text, reject);
                thread::scope(|local| -> Result<()> {
                    let jobs: Vec<_> = programs
                        .iter()
                        .map(|p| local.spawn(move || publish(p)))
                        .collect();
                    for ((name, players), job) in modes.iter().zip(&teams).zip(jobs) {
                        let reload_ns = job.join().unwrap()?;
                        for player in players {
                            player.command.send(None).unwrap();
                        }
                        let ticks: Vec<_> =
                            players.iter().map(|p| p.progress.recv().unwrap()).collect();
                        println!(
                            "engine={name} round={round} edit={edit} reload_ns={reload_ns} ticks={ticks:?}"
                        );
                    }
                    Ok(())
                })?;
                if reject && route == "package" {
                    fs::copy("valid.kgr", &file)?;
                }
            }
        }
        Ok(())
    })
}
