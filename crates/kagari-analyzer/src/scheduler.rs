//! Fixed-size worker lanes for work that is ready to run.

use crossbeam_channel::{Sender, bounded, select_biased, unbounded};
use std::{
    io::{self, Error, ErrorKind},
    thread::{Builder, JoinHandle},
};

type Task = Box<dyn FnOnce() + Send + 'static>;

pub(crate) struct Pool {
    tasks: Sender<Task>,
    stop: Option<Sender<()>>,
    workers: Vec<JoinHandle<()>>,
}

impl Pool {
    pub(crate) fn spawn(name: &str, threads: usize) -> io::Result<Self> {
        if threads == 0 {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "worker pool requires at least one thread",
            ));
        }
        let (tasks, ready) = unbounded::<Task>();
        let (stop, stopped) = bounded::<()>(0);
        let mut pool = Self {
            tasks,
            stop: Some(stop),
            workers: Vec::new(),
        };
        for index in 0..threads {
            let ready = ready.clone();
            let stopped = stopped.clone();
            pool.workers.push(
                Builder::new()
                    .name(format!("{name}-{index}"))
                    .spawn(move || {
                        loop {
                            select_biased! {
                                recv(stopped) -> _ => break,
                                recv(ready) -> task => match task {
                                    Ok(task) => task(),
                                    Err(_) => break,
                                },
                            }
                        }
                    })?,
            );
        }
        Ok(pool)
    }

    /// Enqueues without waiting for a worker. Tasks must not wait for Main.
    pub(crate) fn submit(&self, task: impl FnOnce() + Send + 'static) -> Result<(), String> {
        self.tasks
            .send(Box::new(task))
            .map_err(|_| "worker pool stopped".into())
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // Disconnecting the stop channel wakes every worker. Active tasks finish
        // (or observe their owner's cancellation); queued tasks are discarded.
        drop(self.stop.take());
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}
