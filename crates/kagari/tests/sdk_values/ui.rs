//! A named actor handler returns owned views to the thread that owns the window.
use std::{
    sync::{Mutex, mpsc},
    thread::{self, ThreadId},
};

use kagari::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, KagariValue)]
struct WindowKey {
    slot: u32,
    generation: u32,
}

#[derive(Debug, PartialEq, KagariValue)]
struct View {
    target: WindowKey,
    clicks: i32,
}

struct Window {
    owner: ThreadId,
    key: WindowKey,
    displayed: i32,
}

impl Window {
    fn apply(&mut self, view: View) -> Result<(), WindowKey> {
        assert_eq!(thread::current().id(), self.owner);
        if self.key != view.target {
            return Err(view.target);
        }
        self.displayed = view.clicks;
        Ok(())
    }
}

#[test]
fn queued_clicks_and_views_cannot_reach_a_reused_window() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("ui", ModuleBuilder::value_type::<View>)?
        .build()?;
    let program = engine.compile(include_str!("../fixtures/sdk/values/ui.kgr"))?;
    let on_click = program.bind::<(WindowKey,), View>("on_click")?;
    let original = WindowKey {
        slot: 7,
        generation: 1,
    };
    let replacement = WindowKey {
        generation: 2,
        ..original
    };
    let active = Mutex::new(Some(original));
    let (click, events) = mpsc::channel();
    let (render, views) = mpsc::channel();

    thread::scope(|scope| {
        let active = &active;
        let worker = scope.spawn(move || {
            let mut actor = program.actor();
            for target in events {
                let admitted = *active.lock().unwrap() == Some(target);
                let reply = if admitted {
                    Ok(actor.call(on_click, (target,)).unwrap())
                } else {
                    Err(target)
                };
                if render.send(reply).is_err() {
                    break;
                }
            }
        });
        click.send(original).unwrap();
        let delayed = views.recv().unwrap().unwrap();
        assert_eq!(delayed.clicks, 1);

        // Hold admission while queuing a second click and reusing the slot.
        // The actor cannot observe the old generation even if it dequeues early.
        let mut window = {
            let mut current = active.lock().unwrap();
            click.send(original).unwrap();
            assert_eq!(current.take(), Some(original));
            *current = Some(replacement);
            Window {
                owner: thread::current().id(),
                key: replacement,
                displayed: 0,
            }
        };
        assert_eq!(window.apply(delayed), Err(original));
        assert_eq!(window.displayed, 0);
        assert_eq!(views.recv().unwrap(), Err(original));

        click.send(replacement).unwrap();
        window.apply(views.recv().unwrap().unwrap()).unwrap();
        // The rejected click never reached the stateful script handler.
        assert_eq!(window.displayed, 2);
        drop(click);
        worker.join().unwrap();
    });
    Ok(())
}
