use std::{
    fs,
    io::{self, Error as IoError},
    path::{Path, PathBuf},
    sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel},
    thread::{Builder, JoinHandle},
    time::Duration,
};

use kagari::{Engine, Program, Runtime, RuntimeLimits, TypedFunc, advanced::Watchdog};

use crate::{
    api::{Config, PluginHooks},
    registry::{Binding, CommandId, Error, Owner, Result},
};

pub(crate) fn discover(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if (kind.is_file() && path.extension().is_some_and(|ext| ext == "kgr"))
            || (kind.is_dir() && path.join("Kagari.toml").is_file())
        {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

pub(crate) enum PluginProgram {
    Loose(Program),
    Package(Program),
}

pub(crate) fn compile(engine: &Engine, path: &Path) -> kagari::Result<PluginProgram> {
    if path.is_dir() {
        engine.compile_package(path).map(PluginProgram::Package)
    } else {
        engine.compile_file(path).map(PluginProgram::Loose)
    }
}

fn limits() -> RuntimeLimits {
    RuntimeLimits {
        max_stack_bytes: 512 * 1024,
        max_heap_bytes: 8 * 1024 * 1024,
    }
}

// Expiration requests cooperative cancellation, not preemption of Rust code.
// This host never enters two actors at once. A new arm supersedes the previous
// weak endpoint, which cannot cancel a later turn even if its timer fires late.
pub(crate) struct Timer {
    sender: Option<SyncSender<Watchdog>>,
    worker: Option<JoinHandle<()>>,
}

impl Timer {
    pub(crate) fn new(timeout: Duration) -> io::Result<Self> {
        let (sender, receiver) = sync_channel::<Watchdog>(0);
        let worker = Builder::new()
            .name("plugin-watchdog".into())
            .spawn(move || {
                while let Ok(mut active) = receiver.recv() {
                    loop {
                        match receiver.recv_timeout(timeout) {
                            Ok(next) => active = next,
                            Err(RecvTimeoutError::Timeout) => {
                                active.expire();
                                break;
                            }
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }
            })?;
        Ok(Self {
            sender: Some(sender),
            worker: Some(worker),
        })
    }

    fn arm(&self, actor: &mut Runtime) -> io::Result<()> {
        self.sender
            .as_ref()
            .unwrap()
            .send(actor.arm_watchdog())
            .map_err(|_| IoError::other("watchdog stopped"))
    }
}

pub(crate) fn configure(program: Program, timer: &Timer) -> Result<Config> {
    let configure = program.bind::<(), Config>("configure")?;
    let mut actor = program.actor_with_limits(limits());
    timer.arm(&mut actor)?;
    Ok(actor.call(configure, ())?)
}

impl Drop for Timer {
    fn drop(&mut self) {
        drop(self.sender.take());
        self.worker.take().unwrap().join().expect("watchdog worker");
    }
}

pub(crate) struct Plugin {
    pub(crate) owner: Owner,
    pub(crate) program: PluginProgram,
    actor: Runtime,
    teardown: Option<TypedFunc<(), ()>>,
}

impl Plugin {
    pub(crate) fn stage(
        owner: Owner,
        program: PluginProgram,
        config: Config,
        timer: &Timer,
    ) -> Result<Self> {
        let (PluginProgram::Loose(code) | PluginProgram::Package(code)) = &program;
        let setup = code.bind::<(Config,), ()>("setup")?;
        let teardown = code.try_bind::<(), ()>("teardown")?;
        let mut actor = code.actor_with_limits_and_data(
            limits(),
            PluginHooks {
                registering: true,
                ..PluginHooks::default()
            },
        );
        timer.arm(&mut actor)?;
        actor.call(setup, (config,))?;
        actor.actor_data_mut::<PluginHooks>().unwrap().registering = false;
        Ok(Self {
            owner,
            program,
            actor,
            teardown,
        })
    }

    fn hooks(&self) -> &PluginHooks {
        self.actor.actor_data().unwrap()
    }

    pub(crate) fn bindings(&self) -> impl Iterator<Item = (&Binding, CommandId)> {
        self.hooks()
            .entries
            .iter()
            .enumerate()
            .map(|(index, (key, _))| (key, CommandId(index)))
    }

    pub(crate) fn call(&mut self, id: CommandId, arg: i32, timer: &Timer) -> Result<i32> {
        let (_, hook) = self.hooks().entries.get(id.0).ok_or(Error::Stale)?;
        let hook = hook.clone();
        timer.arm(&mut self.actor)?;
        self.actor.actor_data_mut::<PluginHooks>().unwrap().outbox = Some(Vec::new());
        Ok(self.actor.call_callback(&hook, (arg,))?)
    }

    pub(crate) fn take_requests(&mut self) -> Vec<(String, i32)> {
        self.actor
            .actor_data_mut::<PluginHooks>()
            .unwrap()
            .outbox
            .take()
            .unwrap_or_default()
    }

    pub(crate) fn collect(&mut self) -> kagari::Result<()> {
        self.actor.collect_idle()?;
        Ok(())
    }

    pub(crate) fn teardown(mut self, timer: &Timer) -> Result<()> {
        if let Some(hook) = self.teardown {
            timer.arm(&mut self.actor)?;
            self.actor.call(hook, ())?;
        }
        Ok(())
    }
}
