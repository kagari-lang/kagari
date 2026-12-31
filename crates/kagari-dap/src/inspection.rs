use std::collections::BTreeMap;

use kagari_runtime::debugger::{
    Breakpoint, DebugError, MAX_HANDLES, MAX_PAGE, Page, StopReason, ThreadKind,
};
use serde_json::{Value, from_str, json};

use crate::{
    Target,
    actor::{Edit, FrameKey, Inspection, Motion, Parent},
    breakpoints::{Breakpoints, Coordinates},
    instruction_reference,
    wire::{self, Response},
};

/// Never recycle wire IDs, even when a stop or an entire handle generation expires.
pub(crate) struct Ids(i32);

impl Ids {
    pub fn new() -> Self {
        Self(0)
    }

    pub fn next(&mut self) -> Result<i32, String> {
        self.0 = self.0.checked_add(1).ok_or("wire ID space exhausted")?;
        Ok(self.0)
    }
}

struct Entry {
    handle: usize,
    writable: bool,
    string: bool,
}

#[derive(PartialEq, Eq)]
struct Child {
    handle: usize,
    indexed: bool,
    thread: ThreadKind,
}

pub(crate) struct Stop {
    pub id: i32,
    active: ThreadKind,
    inspection: Box<dyn Inspection>,
    exception: Option<String>,
    frames: BTreeMap<i32, FrameKey>,
    scopes: BTreeMap<i32, FrameKey>,
    children: BTreeMap<i32, Child>,
    entries: BTreeMap<(i32, String), Entry>,
    cursors: BTreeMap<i32, Breakpoint>,
}

fn page(args: &Value, start: &str, count: &str) -> Result<Page, String> {
    let number = |key| {
        args.get(key).map_or(Ok(0), |v| {
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| format!("invalid {key}"))
        })
    };
    let start = number(start)?;
    let count = number(count)?;
    if count > MAX_PAGE {
        return Err(format!("page exceeds {MAX_PAGE}"));
    }
    Ok(Page {
        start,
        count: if count == 0 { MAX_PAGE } else { count },
    })
}

fn intern<T: Eq>(map: &mut BTreeMap<i32, T>, ids: &mut Ids, value: T) -> Result<i32, String> {
    if let Some((&key, _)) = map.iter().find(|(_, v)| **v == value) {
        return Ok(key);
    }
    if map.len() >= MAX_HANDLES {
        return Err("wire table full".into());
    }
    let key = ids.next()?;
    map.insert(key, value);
    Ok(key)
}

impl Stop {
    pub fn new(
        id: i32,
        active: ThreadKind,
        inspection: Box<dyn Inspection>,
        reason: StopReason,
        diagnostic: Option<String>,
    ) -> Self {
        Self {
            id,
            active,
            inspection,
            exception: (reason == StopReason::Trap)
                .then(|| diagnostic.unwrap_or_else(|| "trap".into())),
            frames: BTreeMap::new(),
            scopes: BTreeMap::new(),
            children: BTreeMap::new(),
            entries: BTreeMap::new(),
            cursors: BTreeMap::new(),
        }
    }

    // Runtime cancellation can invalidate the stop without a new endpoint event.
    pub fn validate(&self) -> Result<(), DebugError> {
        self.inspection
            .stack(self.active, Page { start: 0, count: 0 })
            .map(|_| ())
    }

    pub fn resume(&self, motion: Motion) -> Result<(), String> {
        self.inspection.resume(motion).map_err(|e| e.to_string())
    }

    pub fn cursor(&self, args: &Value) -> Result<Breakpoint, String> {
        self.cursors
            .get(&wire::id(args, "targetId")?)
            .copied()
            .ok_or_else(|| "unknown targetId".into())
    }

    fn frame(&self, args: &Value) -> Result<FrameKey, String> {
        self.frames
            .get(&wire::id(args, "frameId")?)
            .copied()
            .ok_or_else(|| "unknown frameId".into())
    }

    pub fn stack_trace(
        &mut self,
        thread: ThreadKind,
        args: &Value,
        ids: &mut Ids,
        target: &Target,
        coords: Coordinates,
        sites: &mut Breakpoints,
    ) -> Response {
        let (total, frames) = self
            .inspection
            .stack(thread, page(args, "startFrame", "levels")?)
            .map_err(|e| e.to_string())?;
        let mut rows = Vec::new();
        for frame in frames {
            let id = intern(
                &mut self.frames,
                ids,
                FrameKey {
                    thread,
                    depth: frame.depth,
                },
            )?;
            sites.observe(frame.site);
            let mut row = json!({"id":id,"name":frame.name,"line":0,"column":0,
                        "instructionPointerReference":instruction_reference(frame.site)});
            coords.location(
                target,
                frame.site,
                frame.origin.as_ref(),
                &mut row,
                &mut sites.references,
            );
            rows.push(row);
        }
        Ok(json!({"stackFrames":rows,"totalFrames":total}))
    }

    pub fn inspect(
        &mut self,
        command: &str,
        args: &Value,
        ids: &mut Ids,
        target: &Target,
        coords: Coordinates,
        sites: &mut Breakpoints,
    ) -> Response {
        match command {
            "scopes" => {
                let frame = self.frame(args)?;
                let id = intern(&mut self.scopes, ids, frame)?;
                Ok(
                    json!({"scopes":[{"name":"Locals","presentationHint":"locals","variablesReference":id,"expensive":false}]}),
                )
            }
            "variables" => self.variables(args, ids),
            "setVariable" => self.set(args),
            "evaluate" => {
                let depth = if args.get("frameId").is_some() {
                    let frame = self.frame(args)?;
                    if frame.thread != self.active {
                        return Err("cannot evaluate in an inactive frame".into());
                    }
                    frame.depth
                } else {
                    0
                };
                let expression = wire::text(args, "expression")?;
                let result = self
                    .inspection
                    .evaluate(depth, expression.into())
                    .map_err(|e| e.to_string())?;
                Ok(json!({"result":result,"variablesReference":0}))
            }
            "exceptionInfo" => {
                let code = self.exception.as_ref().ok_or("not a trap stop")?;
                Ok(json!({"exceptionId":code,"breakMode":"always"}))
            }
            "gotoTargets" => {
                let site = sites.cursor(target, coords, args)?;
                let id = intern(&mut self.cursors, ids, site)?;
                Ok(
                    json!({"targets":[{"id":id,"label":"Run to cursor","line":args["line"].as_u64().unwrap_or(0),"instructionPointerReference":instruction_reference(site)}]}),
                )
            }
            _ => Err("unsupported request".into()),
        }
    }

    fn variables(&mut self, args: &Value, ids: &mut Ids) -> Response {
        let reference = wire::id(args, "variablesReference")?;
        let (parent, indexed, thread) = if let Some(&frame) = self.scopes.get(&reference) {
            (Parent::Locals(frame), false, frame.thread)
        } else {
            let child = self
                .children
                .get(&reference)
                .ok_or("unknown variablesReference")?;
            (Parent::Children(child.handle), child.indexed, child.thread)
        };
        if let Some(filter) = args.get("filter") {
            if !matches!(filter.as_str(), Some("named" | "indexed")) {
                return Err("invalid filter".into());
            }
            if (filter == "indexed") != indexed {
                return Ok(json!({"variables":[]}));
            }
        }
        let getters = wire::flag(args, "invokeGetters", false)?;
        if getters && thread != self.active {
            return Err("inactive frames cannot invoke getters".into());
        }
        let page = page(args, "start", "count")?;
        let rows = self
            .inspection
            .variables(parent, page, getters)
            .map_err(|e| e.to_string())?;
        let new = rows
            .iter()
            .filter(|r| !self.entries.contains_key(&(reference, r.name.clone())))
            .count();
        if new > MAX_HANDLES - self.entries.len() {
            return Err("variable table full".into());
        }
        let mut variables = Vec::new();
        for row in rows {
            let child = if row.children > 0 {
                intern(
                    &mut self.children,
                    ids,
                    Child {
                        handle: row.handle,
                        indexed: row.indexed,
                        thread,
                    },
                )?
            } else {
                0
            };
            let mut value =
                json!({"name":row.name,"type":row.ty,"value":row.value,"variablesReference":child});
            value[if row.indexed {
                "indexedVariables"
            } else {
                "namedVariables"
            }] = row.children.into();
            let writable = thread == self.active && row.writable;
            if !writable {
                value["presentationHint"] = json!({"attributes":["readOnly"]});
            }
            self.entries.insert(
                (reference, row.name),
                Entry {
                    handle: row.handle,
                    writable,
                    string: row.ty == "String",
                },
            );
            variables.push(value);
        }
        Ok(json!({"variables":variables}))
    }

    fn set(&mut self, args: &Value) -> Response {
        let reference = wire::id(args, "variablesReference")?;
        let name = wire::text(args, "name")?;
        let entry = self
            .entries
            .get(&(reference, name.into()))
            .ok_or("unknown variable; fetch its page first")?;
        if !entry.writable {
            return Err(DebugError::ReadOnly.to_string());
        }
        let text = wire::text(args, "value")?;
        let edit = if args.get("valueReference").is_some() {
            let source = wire::id(args, "valueReference")?;
            let child = self.children.get(&source).ok_or("unknown valueReference")?;
            if child.thread != self.active {
                return Err(DebugError::ReadOnly.to_string());
            }
            Edit::Reference(child.handle)
        } else if entry.string {
            Edit::String(if text.starts_with('"') {
                from_str(text).map_err(|_| "invalid string literal")?
            } else {
                text.into()
            })
        } else {
            Edit::Scalar(text.into())
        };
        let replaced = !matches!(edit, Edit::Scalar(_));
        self.inspection
            .edit(entry.handle, edit)
            .map_err(|e| e.to_string())?;
        if replaced {
            self.entries.clear();
            self.children.clear();
            self.scopes.clear();
        }
        Ok(json!({"value":text,"variablesReference":0}))
    }
}
