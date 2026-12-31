//! The session owns wire identity. Only the current inspection owns runtime
//! thread tokens. A complete stop snapshot is the authority for retirement.

use std::collections::HashMap;

use kagari_runtime::debugger::{DebugError, MAX_HANDLES, MAX_PAGE, Page, ThreadKind, ThreadState};
use serde_json::{Value, json};

use crate::{
    actor::Inspection,
    inspection::Ids,
    wire::{self, Response},
};

struct Thread {
    id: i32,
    kind: ThreadKind,
    state: ThreadState,
}

#[derive(Default)]
pub(crate) struct Threads {
    // Active first, then scheduler order. Never keep a history of retired IDs.
    live: Vec<Thread>,
    incomplete: Option<DebugError>,
}

impl Threads {
    // Before the first stop the client still needs an address for Pause.
    // The first active execution consumes the first session ID.
    pub fn active_id(&self) -> i32 {
        self.live.first().map_or(1, |t| t.id)
    }

    pub fn require_active(&self, args: &Value) -> Result<(), String> {
        if wire::id(args, "threadId")? == self.active_id() {
            Ok(())
        } else {
            Err("expected the active threadId".into())
        }
    }

    pub fn resolve(&self, args: &Value) -> Result<ThreadKind, String> {
        let id = wire::id(args, "threadId")?;
        if self.incomplete.is_some() && id != self.active_id() {
            return Err("thread list unavailable".into());
        }
        self.live
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.kind)
            .ok_or_else(|| "unknown threadId".into())
    }

    pub fn list(&self, stopped: bool) -> Response {
        if !stopped {
            return Ok(json!({"threads":[{"id":self.active_id(),"name":"Kagari actor"}]}));
        }
        if let Some(error) = &self.incomplete {
            return Err(error.to_string());
        }
        let threads: Vec<_> = self
            .live
            .iter()
            .map(|thread| {
                let (label, number) = match thread.kind {
                    ThreadKind::Sync(n) => ("Sync", n),
                    ThreadKind::Task(n) => ("Task", n),
                };
                let name = format!("{label} {number} ({:?})", thread.state);
                json!({"id":thread.id,"name":name})
            })
            .collect();
        Ok(json!({"threads":threads}))
    }

    pub fn refresh(
        &mut self,
        ids: &mut Ids,
        active: ThreadKind,
        inspection: &mut dyn Inspection,
    ) -> Result<Option<Vec<i32>>, String> {
        let rows = match snapshot(active, inspection) {
            Ok(rows) => rows,
            // Cancellation or detach can win between the event and any page.
            Err(DebugError::StaleStop | DebugError::Closed | DebugError::NotAttached) => {
                return Ok(None);
            }
            Err(error) => {
                // An oversized list must not prevent continuing the stopped
                // execution, nor imply that unseen tasks terminated.
                self.incomplete = Some(error);
                if let Some(index) = self.live.iter().position(|t| t.kind == active) {
                    self.live.swap(0, index);
                } else {
                    if self.live.len() == MAX_HANDLES {
                        self.live.pop();
                    }
                    self.live.insert(
                        0,
                        Thread {
                            id: ids.next()?,
                            kind: active,
                            state: ThreadState::Active,
                        },
                    );
                }
                return Ok(Some(Vec::new()));
            }
        };
        let mut previous: HashMap<_, _> = self.live.iter().map(|t| (t.kind, t.id)).collect();
        let mut live = Vec::with_capacity(rows.len());
        for (kind, state) in rows {
            let id = match previous.remove(&kind) {
                Some(id) => id,
                None => ids.next()?,
            };
            live.push(Thread { id, kind, state });
        }
        self.live = live;
        self.incomplete = None;
        let mut exited: Vec<_> = previous.into_values().collect();
        exited.sort_unstable();
        Ok(Some(exited))
    }
}

fn snapshot(
    active: ThreadKind,
    inspection: &mut dyn Inspection,
) -> Result<Vec<(ThreadKind, ThreadState)>, DebugError> {
    let mut rows = Vec::new();
    loop {
        let (total, page) = inspection.threads(Page {
            start: rows.len(),
            count: MAX_PAGE,
        })?;
        if total > MAX_HANDLES {
            return Err(DebugError::Budget);
        }
        if page.is_empty() || page.len() > total.saturating_sub(rows.len()) {
            return Err(DebugError::Unavailable);
        }
        rows.extend(page);
        if rows.len() == total {
            break;
        }
    }
    if rows[0] != (active, ThreadState::Active) {
        return Err(DebugError::Unavailable);
    }
    Ok(rows)
}
