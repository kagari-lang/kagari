use kagari_runtime::debugger::{Breakpoint, MAX_HANDLES, SourceBreakpoint};
use serde_json::{Value, json};

use crate::{
    Location, Target,
    wire::{self, Response},
};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Source {
    pub path: String,
    pub fingerprint: Option<[u8; 32]>,
}

impl Source {
    pub fn resolve(&self, target: &Target, line: u32, column: Option<u32>) -> Option<Breakpoint> {
        let sources = target.sources.as_ref()?;
        match &self.fingerprint {
            Some(hash) => sources.resolve_revision(&self.path, hash, line, column),
            None => sources.resolve(&self.path, line, column),
        }
    }

    pub fn logical(&self, line: u32, column: Option<u32>) -> SourceBreakpoint {
        SourceBreakpoint {
            path: self.path.clone(),
            fingerprint: self.fingerprint,
            line,
            column,
        }
    }
}

// Only the session owns wire IDs. Text lifetime and eviction belong to the
// host, so a wire reference cannot keep a retired image or document alive.
#[derive(Default)]
pub(crate) struct References(Vec<Source>);

impl References {
    pub fn describe(&mut self, loc: &Location) -> Option<Value> {
        let mut source = json!({"path":loc.path});
        if let Some(hash) = loc.fingerprint {
            let index = self
                .0
                .iter()
                .position(|s| s.path == loc.path && s.fingerprint == Some(hash));
            let index = match index {
                Some(i) => i,
                None if self.0.len() < MAX_HANDLES => {
                    self.0.push(Source {
                        path: loc.path.clone(),
                        fingerprint: Some(hash),
                    });
                    self.0.len() - 1
                }
                // Never fall back to a client's disk copy of captured text.
                None => return None,
            };
            source["sourceReference"] = (index + 1).into();
        }
        Some(source)
    }

    fn lookup(&self, id: i32, source: &Value) -> Result<&Source, String> {
        let entry = self
            .0
            .get(id as usize - 1)
            .ok_or("unknown sourceReference")?;
        if !source.is_null() && !source.is_object()
            || source.get("path").is_some_and(|p| p != &entry.path)
            || source
                .get("sourceReference")
                .is_some_and(|v| v.as_i64() != Some(id.into()))
        {
            return Err("mismatched sourceReference".into());
        }
        Ok(entry)
    }

    pub fn parse(&self, args: &Value) -> Result<Source, String> {
        let source = &args["source"];
        if source
            .get("sourceReference")
            .is_some_and(|v| v.as_i64() != Some(0))
        {
            return self
                .lookup(wire::id(source, "sourceReference")?, source)
                .cloned();
        }
        let path = wire::text(source, "path")?;
        if path.is_empty() {
            return Err("empty source path".into());
        }
        Ok(Source {
            path: path.into(),
            fingerprint: None,
        })
    }

    pub fn read(&self, target: &Target, args: &Value) -> Response {
        let id = wire::id(args, "sourceReference")?;
        let entry = self.lookup(id, &args["source"])?;
        let text = target
            .sources
            .as_ref()
            .and_then(|s| s.source(&entry.path, entry.fingerprint.as_ref()?))
            .ok_or("source unavailable")?;
        // Bound the copy here. Channel::send checks the final encoded size.
        if text.len() > wire::MAX_PAYLOAD {
            return Err("source exceeds DAP payload limit".into());
        }
        Ok(json!({"content":&*text}))
    }
}
