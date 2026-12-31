use std::collections::{BTreeMap, BTreeSet};

use kagari_runtime::debugger::{
    Breakpoint, BreakpointRule, DebugCommand, FrameOrigin, HitCondition, MAX_HANDLES, MAX_TEXT,
};
use serde_json::{Value, json};

use crate::{
    Target, instruction_reference,
    wire::{self, Response},
};

const MAX_RULES: usize = 1024;

#[derive(Default)]
pub(crate) struct Breakpoints {
    // None identifies the instruction set. Each source owns its own replacement.
    sets: BTreeMap<Option<String>, Vec<BreakpointRule>>,
    known: BTreeSet<Breakpoint>,
}

#[derive(Clone, Copy)]
pub(crate) struct Coordinates {
    pub lines: bool,
    pub columns: bool,
}

impl Coordinates {
    pub fn location(
        self,
        target: &Target,
        site: Breakpoint,
        origin: Option<&FrameOrigin>,
        obj: &mut Value,
    ) {
        if let Some(source) = &target.sources
            && let Some(loc) = source.location(site, origin)
            && !loc.path.is_empty()
            && loc.path.len() <= MAX_TEXT
            && loc.line > 0
            && loc.column > 0
        {
            obj["source"] = json!({"path":loc.path});
            obj["line"] = (loc.line - u32::from(!self.lines)).into();
            obj["column"] = (loc.column - u32::from(!self.columns)).into();
        }
    }

    fn resolve(
        self,
        target: &Target,
        path: &str,
        item: &Value,
    ) -> Result<Option<Breakpoint>, String> {
        let line = coordinate(&item["line"], self.lines)?;
        let column = item
            .get("column")
            .map(|v| coordinate(v, self.columns))
            .transpose()?;
        Ok(target
            .sources
            .as_ref()
            .and_then(|s| s.resolve(path, line, column)))
    }
}

fn coordinate(value: &Value, one_based: bool) -> Result<u32, String> {
    value
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .and_then(|v| v.checked_add(u32::from(!one_based)))
        .filter(|&v| v > 0)
        .ok_or_else(|| "invalid source coordinates".into())
}

fn source(args: &Value) -> Result<&str, String> {
    let source = &args["source"];
    if source
        .get("sourceReference")
        .is_some_and(|v| v.as_i64() != Some(0))
    {
        return Err("unknown sourceReference".into());
    }
    wire::text(source, "path")
}

fn parse_hit(text: &str) -> Result<HitCondition, String> {
    let text = text.trim();
    let (kind, n): (fn(u64) -> HitCondition, _) = if let Some(n) = text.strip_prefix(">=") {
        (HitCondition::AtLeast, n)
    } else if let Some(n) = text.strip_prefix('%') {
        (HitCondition::Every, n)
    } else {
        (HitCondition::Equal, text.strip_prefix("==").unwrap_or(text))
    };
    n.trim()
        .parse()
        .ok()
        .filter(|&n| n > 0)
        .map(kind)
        .ok_or_else(|| "expected N, == N, >= N or % N".into())
}

impl Breakpoints {
    pub fn observe(&mut self, site: Breakpoint) {
        if self.known.len() < MAX_HANDLES {
            self.known.insert(site);
        }
    }

    fn instruction(&self, target: &Target, item: &Value) -> Result<Option<Breakpoint>, String> {
        if item.get("offset").is_some_and(|v| v.as_i64() != Some(0)) {
            return Err("nonzero instruction offsets are unsupported".into());
        }
        let reference = wire::text(item, "instructionReference")?;
        let mut parts = reference.split(':');
        let site = (|| {
            Some(Breakpoint {
                image_id: parts.next()?.parse().ok()?,
                body_index: parts.next()?.parse().ok()?,
                pc: parts.next()?.parse().ok()?,
            })
        })()
        .filter(|&s| instruction_reference(s) == reference);
        Ok(site.filter(|s| {
            self.known.contains(s)
                || target
                    .sources
                    .as_ref()
                    .is_some_and(|map| map.executable(*s))
        }))
    }

    pub fn cursor(
        &self,
        target: &Target,
        coords: Coordinates,
        args: &Value,
    ) -> Result<Breakpoint, String> {
        if args.get("instructionReference").is_some() {
            self.instruction(target, args)?
        } else {
            coords.resolve(target, source(args)?, args)?
        }
        .ok_or_else(|| "no verified instruction at target".into())
    }

    pub fn replace(
        &mut self,
        target: &Target,
        coords: Coordinates,
        args: &Value,
        instructions: bool,
    ) -> Response {
        let path = if instructions {
            None
        } else {
            Some(source(args)?.to_owned())
        };
        let items = match args.get("breakpoints") {
            Some(Value::Array(items)) => items.as_slice(),
            None if !instructions && args.get("lines").is_none() => &[],
            _ => return Err("expected breakpoints array".into()),
        };
        let mut all = self
            .sets
            .iter()
            .filter(|(key, _)| **key != path)
            .flat_map(|(_, rules)| rules.iter().cloned())
            .collect::<Vec<_>>();
        if items.len() > MAX_RULES - all.len() {
            return Err("breakpoint limit exceeded".into());
        }
        let mut rules = Vec::new();
        let mut statuses = Vec::new();
        for item in items {
            let site = match &path {
                Some(path) => coords.resolve(target, path, item)?,
                None => self.instruction(target, item)?,
            };
            let Some(site) = site else {
                statuses.push(json!({"verified":false,"message":"no verified instruction"}));
                continue;
            };
            let field = |name| item.get(name).map(|_| wire::text(item, name)).transpose();
            let mut rule = BreakpointRule::new(site);
            rule.condition = field("condition")?.map(str::to_owned);
            rule.hit_condition = field("hitCondition")?.map(parse_hit).transpose()?;
            rule.log_message = field("logMessage")?.map(str::to_owned);
            rules.push(rule);
            statuses
                .push(json!({"verified":true,"instructionReference":instruction_reference(site)}));
        }
        all.extend_from_slice(&rules);
        // Commit only after the runtime has parsed *all* conditions and templates.
        target
            .actor
            .command(DebugCommand::SetBreakpointRules(all))
            .map_err(|e| e.to_string())?;
        if rules.is_empty() {
            self.sets.remove(&path);
        } else {
            self.sets.insert(path, rules);
        }
        Ok(json!({"breakpoints":statuses}))
    }
}
