use std::{
    collections::{BTreeMap, VecDeque},
    io, result,
};

use kagari::ExecutionError;

use crate::{
    api::Config,
    plugin::{Plugin, PluginProgram, Timer},
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Script(#[from] kagari::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("binding already taken: {0:?}")]
    Conflict(Binding),
    #[error("unknown binding: {0:?}")]
    Unknown(Binding),
    #[error("reload input must match the installed plugin kind")]
    WrongInput,
    #[error("stale plugin route")]
    Stale,
    #[error("plugin identity exhausted")]
    Exhausted,
    #[error("command queue full")]
    QueueFull,
}

impl From<ExecutionError> for Error {
    fn from(error: ExecutionError) -> Self {
        Self::Script(error.into())
    }
}

pub(crate) type Result<T> = result::Result<T, Error>;

pub(crate) const MAX_COMMANDS_PER_TICK: usize = 8;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Binding {
    Event(String),
    Shortcut(String),
    Command(String),
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct PluginId(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Owner {
    pub(crate) id: PluginId,
    pub(crate) generation: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct CommandId(pub(crate) usize);

#[derive(Clone, Copy)]
struct Route {
    owner: Owner,
    command: CommandId,
}

struct Request {
    sender: Owner,
    target: Route,
    argument: i32,
}

#[derive(Default)]
struct CommandRegistry {
    routes: BTreeMap<Binding, Vec<Route>>,
    pending: VecDeque<Request>,
}

impl CommandRegistry {
    fn remove(&mut self, plugin: &Plugin) {
        for (key, _) in plugin.bindings() {
            let routes = self.routes.get_mut(key).unwrap();
            routes.retain(|route| route.owner != plugin.owner);
            if routes.is_empty() {
                self.routes.remove(key);
            }
        }
    }

    fn publish(&mut self, candidate: &Plugin, previous: Option<&Plugin>) -> Result<()> {
        for (key, _) in candidate.bindings() {
            if !matches!(key, Binding::Event(_))
                && let Some(existing) = self.routes.get(key)
                && existing[0].owner.id != candidate.owner.id
            {
                return Err(Error::Conflict(key.clone()));
            }
        }
        // No script runs and no recoverable work remains between removal and insertion.
        if let Some(old) = previous {
            self.remove(old);
        }
        for (key, command) in candidate.bindings() {
            self.routes.entry(key.clone()).or_default().push(Route {
                owner: candidate.owner,
                command,
            });
        }
        Ok(())
    }

    fn enqueue(&mut self, sender: Owner, name: String, argument: i32) -> Result<()> {
        let key = Binding::Command(name);
        let target = self.routes.get(&key).ok_or(Error::Unknown(key))?;
        if self.pending.len() >= 1024 {
            return Err(Error::QueueFull);
        }
        self.pending.push_back(Request {
            sender,
            target: target[0],
            argument,
        });
        Ok(())
    }
}

pub(crate) struct Host {
    pub(crate) timer: Timer,
    pub(crate) config: Config,
    pub(crate) plugins: BTreeMap<PluginId, Plugin>,
    registry: CommandRegistry,
    next_id: u64,
}

impl Host {
    pub(crate) fn new(timer: Timer, config: Config) -> Self {
        Self {
            timer,
            config,
            plugins: BTreeMap::new(),
            registry: CommandRegistry::default(),
            next_id: 0,
        }
    }

    pub(crate) fn register(&mut self, program: PluginProgram) -> Result<PluginId> {
        let id = PluginId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or(Error::Exhausted)?;
        let owner = Owner { id, generation: 0 };
        let plugin = Plugin::stage(owner, program, self.config, &self.timer)?;
        self.publish(plugin)?;
        Ok(id)
    }

    pub(crate) fn publish(&mut self, candidate: Plugin) -> Result<()> {
        let id = candidate.owner.id;
        self.registry.publish(&candidate, self.plugins.get(&id))?;
        if let Some(old) = self.plugins.insert(id, candidate)
            && let Err(error) = old.teardown(&self.timer)
        {
            eprintln!("{id:?}: retired plugin teardown failed: {error}");
        }
        Ok(())
    }

    fn invoke(&mut self, route: Route, argument: i32) -> Result<i32> {
        let plugin = self
            .plugins
            .get_mut(&route.owner.id)
            .filter(|p| p.owner == route.owner)
            .ok_or(Error::Stale)?;
        let result = plugin.call(route.command, argument, &self.timer);
        // Resolve names before yielding to the host loop. A later replacement
        // must not redirect already submitted work to a new generation.
        let mut submitted = Ok(());
        for (name, arg) in plugin.take_requests() {
            submitted = submitted.and(self.registry.enqueue(route.owner, name, arg));
        }
        let value = result?;
        submitted?;
        Ok(value)
    }

    pub(crate) fn dispatch(&mut self, key: Binding, argument: i32) -> Vec<(PluginId, Result<i32>)> {
        let routes = self.registry.routes.get(&key).cloned().unwrap_or_default();
        routes
            .into_iter()
            .map(|route| (route.owner.id, self.invoke(route, argument)))
            .collect()
    }

    pub(crate) fn tick(&mut self) -> Vec<Result<i32>> {
        // Snapshot the FIFO prefix: requests submitted during this tick must wait.
        let count = self.registry.pending.len().min(MAX_COMMANDS_PER_TICK);
        let mut results = Vec::with_capacity(count);
        for _ in 0..count {
            let request = self.registry.pending.pop_front().unwrap();
            let live = self
                .plugins
                .get(&request.sender.id)
                .is_some_and(|p| p.owner == request.sender);
            results.push(if live {
                self.invoke(request.target, request.argument)
            } else {
                Err(Error::Stale)
            });
        }
        results
    }

    pub(crate) fn unload(&mut self, id: PluginId) -> Result<()> {
        let plugin = self.plugins.remove(&id).ok_or(Error::Stale)?;
        self.registry.remove(&plugin);
        plugin.teardown(&self.timer)
    }

    pub(crate) fn unload_all(mut self) -> Result<()> {
        let mut result = Ok(());
        while let Some(&id) = self.plugins.keys().next() {
            result = result.and(self.unload(id));
        }
        result
    }
}
