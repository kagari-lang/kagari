use std::collections::BTreeMap;

use kagari_runtime::debugger::{DebugError, MAX_HANDLES, MAX_PAGE, Page, StopReason, ThreadKind};
use serde_json::{Value, from_str, json};

use crate::{
    Target,
    actor::{Edit, FrameKey, Inspection, Motion, Parent, Row},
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    frame: FrameKey,
    total: usize,
}

struct Entry {
    parent: i32,
    position: usize,
    thread: ThreadKind,
    row: Row,
}

pub(crate) struct Stop {
    pub id: i32,
    active: ThreadKind,
    inspection: Box<dyn Inspection>,
    exception: Option<String>,
    frames: BTreeMap<i32, FrameKey>,
    scopes: BTreeMap<i32, Scope>,
    names: BTreeMap<(i32, String), i32>,
    entries: BTreeMap<i32, Entry>,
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
    Ok(Page { start, count })
}

fn intern<T: Eq>(
    map: &mut BTreeMap<i32, T>,
    ids: &mut Ids,
    value: T,
) -> Result<Option<i32>, String> {
    if let Some((&key, _)) = map.iter().find(|(_, v)| **v == value) {
        return Ok(Some(key));
    }
    if map.len() >= MAX_HANDLES {
        return Ok(None);
    }
    let key = ids.next()?;
    map.insert(key, value);
    Ok(Some(key))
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
            names: BTreeMap::new(),
            entries: BTreeMap::new(),
        }
    }

    // Runtime cancellation can invalidate the stop without a new endpoint event.
    pub fn is_current(&self) -> bool {
        self.inspection.is_current()
    }

    pub fn validate(&self) -> Result<(), DebugError> {
        self.is_current().then_some(()).ok_or(DebugError::StaleStop)
    }

    pub fn resume(&self, motion: Motion) -> Result<(), String> {
        self.inspection.resume(motion).map_err(|e| e.to_string())
    }

    fn invalidate_variables(&mut self) {
        self.entries.clear();
        self.names.clear();
        self.scopes.clear();
    }

    fn exhausted(&mut self) -> String {
        if let Err(error) = self.inspection.release_handles() {
            return error.to_string();
        }
        self.invalidate_variables();
        self.frames.clear();
        "inspection budget exceeded; handles released, refetch stackTrace, scopes and a smaller page".into()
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
        let mut page = page(args, "startFrame", "levels")?;
        let unpaged = page.count == 0;
        if unpaged {
            page.count = MAX_PAGE;
        }
        let (total, frames) = self
            .inspection
            .stack(thread, page)
            .map_err(|e| e.to_string())?;
        if unpaged && total.saturating_sub(page.start) > MAX_PAGE {
            return Err(format!(
                "stack has {total} frames; request at most {MAX_PAGE} levels"
            ));
        }
        let mut rows = Vec::new();
        for frame in frames {
            let Some(id) = intern(
                &mut self.frames,
                ids,
                FrameKey {
                    thread,
                    depth: frame.depth,
                },
            )?
            else {
                return Err(self.exhausted());
            };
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

    pub fn inspect(&mut self, command: &str, args: &Value, ids: &mut Ids) -> Response {
        match command {
            "scopes" => {
                let frame = self.frame(args)?;
                let (total, _) =
                    self.fetch(Parent::Locals(frame), Page { start: 0, count: 0 }, false)?;
                let Some(id) = intern(&mut self.scopes, ids, Scope { frame, total })? else {
                    return Err(self.exhausted());
                };
                Ok(
                    json!({"scopes":[{"name":"Locals","presentationHint":"locals",
                    "variablesReference":id,"namedVariables":total,"expensive":false}]}),
                )
            }
            "variables" => self.variables(args, ids),
            "setVariable" => self.set(args, ids),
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

            _ => Err("unsupported request".into()),
        }
    }

    fn fetch(
        &mut self,
        parent: Parent,
        page: Page,
        getters: bool,
    ) -> Result<(usize, Vec<Row>), String> {
        self.inspection
            .variables(parent, page, getters)
            .map_err(|error| match error {
                DebugError::Budget => self.exhausted(),
                error => error.to_string(),
            })
    }

    fn parent(&self, reference: i32) -> Result<(Parent, ThreadKind, bool, usize), String> {
        if let Some(scope) = self.scopes.get(&reference) {
            return Ok((
                Parent::Locals(scope.frame),
                scope.frame.thread,
                false,
                scope.total,
            ));
        }
        let entry = self
            .entries
            .get(&reference)
            .filter(|e| e.row.children > 0)
            .ok_or("unknown variablesReference")?;
        Ok((
            Parent::Children(entry.row.handle),
            entry.thread,
            entry.row.indexed,
            entry.row.children,
        ))
    }

    fn register(
        &mut self,
        ids: &mut Ids,
        parent: i32,
        position: usize,
        thread: ThreadKind,
        mut row: Row,
    ) -> Result<i32, String> {
        let key = (parent, row.name.clone());
        let id = if let Some(&id) = self.names.get(&key) {
            id
        } else {
            if self.entries.len() >= MAX_HANDLES {
                return Err(self.exhausted());
            }
            let id = ids.next()?;
            self.names.insert(key, id);
            id
        };
        row.writable &= thread == self.active;
        self.entries.insert(
            id,
            Entry {
                parent,
                position,
                thread,
                row,
            },
        );
        Ok(id)
    }

    fn describe(&self, id: i32) -> Value {
        let row = &self.entries[&id].row;
        let mut value = json!({"value":row.value,"type":row.ty,"valueReference":id,
            "variablesReference":if row.children > 0 { id } else { 0 }});
        value[if row.indexed {
            "indexedVariables"
        } else {
            "namedVariables"
        }] = row.children.into();
        value
    }

    fn variables(&mut self, args: &Value, ids: &mut Ids) -> Response {
        let reference = wire::id(args, "variablesReference")?;
        let (parent, thread, indexed, total) = self.parent(reference)?;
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
        let mut page = page(args, "start", "count")?;
        if page.count == 0 {
            page.count = total.saturating_sub(page.start);
            if page.count > MAX_PAGE {
                return Err(format!(
                    "{total} variables; request start and count at most {MAX_PAGE}"
                ));
            }
        }
        let (_, rows) = self.fetch(parent, page, getters)?;
        let mut variables = Vec::with_capacity(rows.len());
        for (offset, row) in rows.into_iter().enumerate() {
            let id = self.register(ids, reference, page.start + offset, thread, row)?;
            let mut value = self.describe(id);
            let row = &self.entries[&id].row;
            value["name"] = json!(row.name);
            if !row.writable {
                value["presentationHint"] = json!({"attributes":["readOnly"]});
            }
            variables.push(value);
        }
        Ok(json!({"variables":variables}))
    }

    fn set(&mut self, args: &Value, ids: &mut Ids) -> Response {
        let reference = wire::id(args, "variablesReference")?;
        let name = wire::text(args, "name")?;
        let id = self
            .names
            .get(&(reference, name.into()))
            .ok_or("unknown variable; fetch its page first")?;
        let entry = &self.entries[id];
        if !entry.row.writable {
            return Err(DebugError::ReadOnly.to_string());
        }
        let text = wire::text(args, "value")?;
        let (edit, fallback) = if args.get("valueReference").is_some() {
            let source = wire::id(args, "valueReference")?;
            let source = self.entries.get(&source).ok_or("unknown valueReference")?;
            if source.thread != self.active {
                return Err(DebugError::ReadOnly.to_string());
            }
            (Edit::Reference(source.row.handle), source.row.value.clone())
        } else if entry.row.ty == "String" {
            let value: String = if text.starts_with('"') {
                from_str(text).map_err(|_| "invalid string literal")?
            } else {
                text.into()
            };
            let summary = format!("{value:?}");
            (Edit::String(value), summary)
        } else {
            (Edit::Scalar(text.into()), text.into())
        };
        let replaced = !matches!(edit, Edit::Scalar(_));
        let position = entry.position;
        self.inspection
            .edit(entry.row.handle, edit)
            .map_err(|e| e.to_string())?;

        // The store has committed. A lost stop during readback must not turn it
        // into a failed edit or echo unrelated client text for a reference.
        let refreshed = if replaced {
            self.refresh_path(ids, reference, position)
        } else {
            self.refresh_one(ids, reference, position)
        };
        Ok(match refreshed {
            Ok(id) => self.describe(id),
            Err(_) => json!({"value":fallback,"variablesReference":0}),
        })
    }

    fn refresh_one(&mut self, ids: &mut Ids, parent: i32, start: usize) -> Result<i32, String> {
        let (query, thread, _, _) = self.parent(parent)?;
        let (_, mut rows) = self.fetch(query, Page { start, count: 1 }, false)?;
        self.register(
            ids,
            parent,
            start,
            thread,
            rows.pop().ok_or("missing variable")?,
        )
    }

    fn refresh_path(
        &mut self,
        ids: &mut Ids,
        mut parent: i32,
        position: usize,
    ) -> Result<i32, String> {
        // Only the selected ordinals survive replacement, never VM handles.
        let mut path = vec![position];
        while let Some(entry) = self.entries.get(&parent) {
            path.push(entry.position);
            parent = entry.parent;
        }
        let scope = self.scopes[&parent];
        self.invalidate_variables();
        // A cycle could make the store redirect an earlier edge of this path.
        // Do not issue a fresh expansion ID for a potentially different object.
        if path.len() > 2 && path[1..path.len() - 1].contains(&position) {
            return Err("potentially redirected path".into());
        }
        let mut id = ids.next()?;
        self.scopes.insert(id, scope);
        for index in path.into_iter().rev() {
            id = self.refresh_one(ids, id, index)?;
        }
        Ok(id)
    }
}
