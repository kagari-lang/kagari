use std::collections::{BTreeMap, BTreeSet};

use kagari_runtime::debugger::{
    Breakpoint, BreakpointRule, BreakpointTarget, DebugCommand, FrameOrigin, HitCondition,
    MAX_HANDLES, MAX_TEXT,
};
use serde_json::{Value, json};

use crate::{
    Target, instruction_reference,
    sources::{References, Source},
    wire::{self, Response},
};

const MAX_RULES: usize = 1024;

#[derive(Default)]
pub(crate) struct Breakpoints {
    // None identifies the instruction set. Each source owns its own replacement.
    sets: BTreeMap<Option<Source>, Vec<BreakpointRule>>,
    pub references: References,
    known: BTreeSet<Breakpoint>,
    next_counter: u64,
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
        references: &mut References,
    ) {
        if let Some(source) = &target.sources
            && let Some(loc) = source.location(site, origin)
            && !loc.path.is_empty()
            && loc.path.len() <= MAX_TEXT
            && loc.line > 0
            && loc.column > 0
            && let Some(description) = references.describe(&loc)
        {
            obj["source"] = description;
            obj["line"] = (loc.line - u32::from(!self.lines)).into();
            obj["column"] = (loc.column - u32::from(!self.columns)).into();
        }
    }

    fn position(self, item: &Value) -> Result<(u32, Option<u32>), String> {
        let line = coordinate(&item["line"], self.lines)?;
        let column = item
            .get("column")
            .map(|v| coordinate(v, self.columns))
            .transpose()?;
        Ok((line, column))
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
            let (line, column) = coords.position(args)?;
            self.references.parse(args)?.resolve(target, line, column)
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
            Some(self.references.parse(args)?)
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
            let (site, logical) = if let Some(source) = &path {
                let (line, column) = coords.position(item)?;
                let live = target.sources.as_ref().is_some_and(|s| s.tracks_reload());
                (
                    source.resolve(target, line, column),
                    live.then(|| source.logical(line, column)),
                )
            } else {
                (self.instruction(target, item)?, None)
            };
            statuses.push(match site {
                Some(site) => {
                    json!({"verified":true,"instructionReference":instruction_reference(site)})
                }
                None => json!({"verified":false,"message":"no verified instruction"}),
            });
            // A path can acquire an executable position on a later adoption.
            // Parse even pending rules now, before committing the replacement.
            let mut rule = match (logical, site) {
                (Some(source), _) => BreakpointRule::at(BreakpointTarget::Source(source)),
                (None, Some(site)) => BreakpointRule::new(site),
                (None, None) => continue,
            };
            let field = |name| item.get(name).map(|_| wire::text(item, name)).transpose();
            rule.condition = field("condition")?.map(str::to_owned);
            rule.hit_condition = field("hitCondition")?.map(parse_hit).transpose()?;
            rule.log_message = field("logMessage")?.map(str::to_owned);
            if rule.hit_condition.is_some() {
                self.next_counter = self
                    .next_counter
                    .checked_add(1)
                    .ok_or("counter IDs exhausted")?;
                rule.counter_id = Some(self.next_counter);
            }
            rules.push(rule);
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
