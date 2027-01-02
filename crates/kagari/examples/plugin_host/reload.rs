use std::path::Path;

use kagari::Engine;

use crate::{
    plugin::{Plugin, PluginProgram},
    registry::{Error, Host, Owner, PluginId, Result},
};

pub(crate) enum Edit<'a> {
    Loose(&'a str),
    PackageFile(&'a str, &'a str),
}

pub(crate) enum Replacement<'a> {
    Loose(&'a str),
    PackageDir(&'a Path),
}

pub(crate) enum Reload<'a> {
    KeepCallbacks(Edit<'a>),
    Reregister(&'a Engine, Replacement<'a>),
}

impl Host {
    pub(crate) fn reload(&mut self, id: PluginId, policy: Reload<'_>) -> Result<()> {
        let live = self.plugins.get(&id).ok_or(Error::Stale)?;
        match policy {
            Reload::KeepCallbacks(edit) => {
                match (&live.program, edit) {
                    (PluginProgram::Loose(code), Edit::Loose(text)) => code.reload_source(text)?,
                    (PluginProgram::Package(code), Edit::PackageFile(path, text)) => {
                        code.reload_files([(path, text)])?;
                    }
                    _ => return Err(Error::WrongInput),
                }
                Ok(())
            }
            Reload::Reregister(engine, input) => {
                // Stage a separate installation: neither a setup trap nor a route
                // conflict may change the live actor's ordinary inner calls.
                let program = match (&live.program, input) {
                    (PluginProgram::Loose(_), Replacement::Loose(text)) => {
                        PluginProgram::Loose(engine.compile(text)?)
                    }
                    (PluginProgram::Package(_), Replacement::PackageDir(dir)) => {
                        PluginProgram::Package(engine.compile_package(dir)?)
                    }
                    _ => return Err(Error::WrongInput),
                };
                let generation = live
                    .owner
                    .generation
                    .checked_add(1)
                    .ok_or(Error::Exhausted)?;
                let candidate =
                    Plugin::stage(Owner { id, generation }, program, self.config, &self.timer)?;
                self.publish(candidate)
            }
        }
    }
}
