use std::{
    io::{self, Error},
    sync::{
        atomic::Ordering,
        mpsc::{Receiver, RecvTimeoutError, TryRecvError, sync_channel},
    },
    thread::Builder,
    time::Duration,
};

use kagari_runtime::debugger::{DebugCommand, DebugError, MAX_OUTPUT_EVENTS, StopReason};
use serde_json::{Value, json};

use crate::{
    Adapter, Launch, Mode, Notifications, Target,
    actor::{Event, Motion},
    breakpoints::{Breakpoints, Coordinates},
    inspection::{Ids, Stop},
    threads::Threads,
    transport::Channel,
    wire::{self, Request, Response, event, response},
};

type LaunchResult = Receiver<Result<Launch, String>>;
pub(crate) type Task = Box<dyn FnOnce(Notifications) + Send>;

struct Pending {
    request: Request,
    stop_on_entry: bool,
    result: LaunchResult,
}

struct Session {
    channel: Channel,
    mode: Option<Mode>,
    coords: Option<Coordinates>,
    pending: Option<Pending>,
    target: Option<Target>,
    task: Option<Task>,
    configured: bool,
    stop: Option<Stop>,
    ids: Ids,
    threads: Threads,
    sites: Breakpoints,
    invalidated: bool,
}

pub(crate) fn run(adapter: Adapter, channel: Channel, task: Option<Task>) -> io::Result<()> {
    let mut session = Session {
        channel,
        mode: Some(adapter.0),
        coords: None,
        pending: None,
        target: None,
        task,
        configured: false,
        stop: None,
        ids: Ids::new(),
        threads: Threads::default(),
        sites: Breakpoints::default(),
        invalidated: false,
    };
    loop {
        session.channel.control.check()?;
        session.channel.check_writer()?;
        if !session.channel.notices.is_cancelled() {
            session.poll()?;
        }
        let mut request = match session
            .channel
            .input
            .recv_timeout(Duration::from_millis(10))
        {
            Ok(request) => request,
            Err(RecvTimeoutError::Disconnected) => return session.finish(),
            Err(RecvTimeoutError::Timeout) => continue,
        };
        let args = request.take_arguments()?;
        if request.command == "disconnect"
            || (request.command == "cancel"
                && session
                    .pending
                    .as_ref()
                    .is_some_and(|pending| args["requestId"] == pending.request.seq))
        {
            session.finish()?;
            return session.channel.send(response(&request, Ok(json!({}))));
        }
        session.request(request, &args)?;
    }
}

fn capabilities() -> Value {
    json!({
        "supportsConfigurationDoneRequest":true,"supportsSetVariable":true,
        "supportsEvaluateForHovers":true,"supportsConditionalBreakpoints":true,
        "supportsHitConditionalBreakpoints":true,"supportsLogPoints":true,
        "supportsInstructionBreakpoints":true,"supportsSteppingGranularity":true,
        "supportsDelayedStackTraceLoading":true,"supportsGotoTargetsRequest":true,
        "supportsExceptionInfoRequest":true,"supportsCancelRequest":true,
        "exceptionBreakpointFilters":[{"filter":"trap","label":"Kagari traps","default":false}]
    })
}

impl Session {
    fn finish(&mut self) -> io::Result<()> {
        self.channel.control.interrupt();
        self.channel.control.check()?;
        if let Some(pending) = self.pending.take() {
            self.channel
                .send(response(&pending.request, Err("cancelled".into())))?;
        }
        Ok(())
    }

    fn request(&mut self, request: Request, args: &Value) -> io::Result<()> {
        let command = request.command.as_str();
        let result = if !args.is_null() && !args.is_object() {
            Err("invalid arguments".into())
        } else if command == "initialize" && self.coords.is_none() {
            self.initialize(args)
        } else if self.coords.is_none() {
            Err("initialize first".into())
        } else if command == "cancel" {
            Ok(json!({}))
        } else if command == "launch" && self.channel.notices.is_cancelled() {
            Err("cancelled".into())
        } else if command == "launch" && matches!(self.mode, Some(Mode::Launch(_))) {
            match self.launch(args) {
                Ok((stop_on_entry, result)) => {
                    self.pending = Some(Pending {
                        request,
                        stop_on_entry,
                        result,
                    });
                    return Ok(());
                }
                Err(e) => Err(e),
            }
        } else if command == "attach" && matches!(self.mode, Some(Mode::Attach(_))) {
            let Some(Mode::Attach(target)) = self.mode.take() else {
                unreachable!()
            };
            self.attach(target)
        } else {
            self.dispatch(command, args)
        };
        let ok = result.is_ok();
        self.channel.send(response(&request, result))?;
        if ok {
            match command {
                "attach" => self.channel.send(event("initialized", json!({})))?,
                "continue" | "next" | "stepIn" | "stepOut" | "goto" | "runToCursor" => {
                    self.channel.send(event(
                        "continued",
                        json!({"threadId":self.threads.active_id(),"allThreadsContinued":true}),
                    ))?;
                }
                "setVariable" if self.invalidated => {
                    self.channel
                        .send(event("invalidated", json!({"areas":["variables"]})))?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn initialize(&mut self, args: &Value) -> Response {
        if args.get("pathFormat").is_some_and(|v| v != "path") {
            return Err("only path keys supported".into());
        }
        self.invalidated = wire::flag(args, "supportsInvalidatedEvent", false)?;
        self.coords = Some(Coordinates {
            lines: wire::flag(args, "linesStartAt1", true)?,
            columns: wire::flag(args, "columnsStartAt1", true)?,
        });
        Ok(capabilities())
    }

    fn launch(&mut self, args: &Value) -> Result<(bool, LaunchResult), String> {
        let program = wire::text(args, "program")?.to_owned();
        if program.is_empty() || wire::flag(args, "noDebug", false)? {
            return Err("expected a debug program".into());
        }
        let stop_on_entry = wire::flag(args, "stopOnEntry", false)?;
        let Some(Mode::Launch(host)) = self.mode.take() else {
            unreachable!()
        };
        let notices = self.channel.notices.clone();
        let (send, result) = sync_channel(1);
        Builder::new()
            .spawn(move || {
                let _ = send.try_send(host(program, notices));
            })
            .map_err(|e| e.to_string())?;

        Ok((stop_on_entry, result))
    }

    fn attach(&mut self, target: Target) -> Response {
        self.channel.control.attach(&target)?;
        self.target = Some(target);
        Ok(json!({}))
    }

    fn complete_launch(&mut self) -> io::Result<()> {
        let Some(pending) = &self.pending else {
            return Ok(());
        };
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => Err("host launch worker stopped".into()),
        };
        if self.channel.notices.is_cancelled() {
            return Ok(());
        }
        let pending = self.pending.take().unwrap();
        let result = result.and_then(|launch| {
            self.channel.control.attach(&launch.target)?;
            if self.channel.notices.is_cancelled() {
                return Err("cancelled".into());
            }
            if pending.stop_on_entry
                && let Err(error) = launch.target.actor.command(DebugCommand::Pause)
            {
                self.channel.control.detach();
                return Err(error.to_string());
            }
            self.target = Some(launch.target);
            self.task = Some(Box::new(move |_| (launch.run)()));
            Ok(json!({}))
        });
        let ok = result.is_ok();
        self.channel.send(response(&pending.request, result))?;
        if ok {
            self.channel.send(event("initialized", json!({})))?;
        }
        Ok(())
    }

    fn dispatch(&mut self, command: &str, args: &Value) -> Response {
        if args.get("stopId").is_some()
            && Some(wire::id(args, "stopId")?) != self.stop.as_ref().map(|s| s.id)
        {
            return Err("unknown stopId".into());
        }
        if self.channel.notices.is_cancelled()
            && command != "threads"
            && !(command == "configurationDone" && self.task.is_none())
        {
            return Err("cancelled".into());
        }
        let coords = self.coords.ok_or("not initialized")?;
        let target = self.target.as_ref().ok_or("no attached target")?;
        let send = |cmd| target.actor.command(cmd).map_err(|e| e.to_string());
        match command {
            "configurationDone" if !self.configured => {
                if let Some(run) = self.task.take() {
                    let notices = self.channel.notices.clone();
                    if let Err(error) = Builder::new().spawn(move || run(notices)) {
                        self.channel.notices.terminated();
                        return Err(error.to_string());
                    }
                }
                self.configured = true;
                Ok(json!({}))
            }
            "threads" => {
                if let Some(stop) = &self.stop
                    && let Err(error) = stop.validate()
                {
                    self.stop = None;
                    return Err(error.to_string());
                }
                self.threads.list(self.stop.is_some())
            }
            "source" => self.sites.references.read(target, args),
            "setBreakpoints" | "setInstructionBreakpoints" => {
                self.sites
                    .replace(target, coords, args, command == "setInstructionBreakpoints")
            }
            "setExceptionBreakpoints" => {
                let filters = args["filters"].as_array().ok_or("missing filters")?;
                if filters.iter().any(|v| v != "trap")
                    || args.get("filterOptions").is_some()
                    || args.get("exceptionOptions").is_some()
                {
                    return Err("unsupported exception filter".into());
                }
                send(DebugCommand::SetBreakOnTrap(!filters.is_empty()))?;
                Ok(json!({}))
            }
            "pause" => {
                self.threads.require_active(args)?;
                send(DebugCommand::Pause)?;
                Ok(json!({}))
            }
            "continue" | "next" | "stepIn" | "stepOut" | "goto" | "runToCursor" => {
                self.threads.require_active(args)?;
                let stop = self.stop.as_ref().ok_or("actor not stopped")?;
                let motion = match command {
                    "continue" => Motion::Continue,
                    "next" => Motion::Over,
                    "stepIn" => Motion::Into,
                    "stepOut" => Motion::Out,
                    "goto" => Motion::Cursor(stop.cursor(args)?),
                    _ => Motion::Cursor(self.sites.cursor(target, coords, args)?),
                };
                stop.resume(motion)?;
                self.stop = None;
                Ok(json!({"allThreadsContinued":true}))
            }
            "stackTrace" => {
                let stop = self.stop.as_mut().ok_or("actor not stopped")?;
                let thread = self.threads.resolve(args)?;
                stop.stack_trace(thread, args, &mut self.ids, target, coords, &mut self.sites)
            }
            "scopes" | "variables" | "setVariable" | "evaluate" | "gotoTargets"
            | "exceptionInfo" => {
                let stop = self.stop.as_mut().ok_or("actor not stopped")?;
                if command == "exceptionInfo"
                    || (command == "evaluate" && args.get("threadId").is_some())
                {
                    self.threads.require_active(args)?;
                }
                if matches!(
                    command,
                    "exceptionInfo" | "scopes" | "gotoTargets" | "variables"
                ) && let Err(e) = stop.validate()
                {
                    self.stop = None;
                    return Err(e.to_string());
                }
                stop.inspect(
                    command,
                    args,
                    &mut self.ids,
                    target,
                    coords,
                    &mut self.sites,
                )
            }
            _ => Err("unsupported or out-of-order request".into()),
        }
    }

    fn poll(&mut self) -> io::Result<()> {
        self.complete_launch()?;
        let mut finished = self.channel.notices.finished.load(Ordering::Acquire);
        let Some(target) = &self.target else {
            return Ok(());
        };
        for _ in 0..=MAX_OUTPUT_EVENTS {
            let event_result = target.actor.clone().poll();
            if self.channel.notices.is_cancelled() {
                return Ok(());
            }
            match event_result {
                Ok(None) => break,
                Err(DebugError::Closed) => {
                    finished = true;
                    break;
                }
                Err(e) => return Err(Error::other(e)),
                Ok(Some(Event::Log(site, text))) => {
                    let mut body = json!({"category":"console","output":text});
                    self.coords.unwrap().location(
                        target,
                        site,
                        None,
                        &mut body,
                        &mut self.sites.references,
                    );
                    self.channel.send(event("output", body))?;
                }
                Ok(Some(Event::Stop {
                    thread,
                    reason,
                    diagnostic,
                    site,
                    mut inspection,
                })) => {
                    self.stop = None;
                    let Some(exited) = self
                        .threads
                        .refresh(&mut self.ids, thread, inspection.as_mut())
                        .map_err(Error::other)?
                    else {
                        continue;
                    };
                    if self.channel.notices.is_cancelled() {
                        return Ok(());
                    }
                    for id in exited {
                        self.channel
                            .send(event("thread", json!({"reason":"exited","threadId":id})))?;
                    }
                    self.sites.observe(site);
                    let name = match reason {
                        StopReason::Pause => "pause",
                        StopReason::Step => "step",
                        StopReason::RunToCursor => "goto",
                        StopReason::Trap => "exception",
                        StopReason::Breakpoint | StopReason::Diagnostic => "breakpoint",
                    };
                    let id = self.ids.next().map_err(Error::other)?;
                    let mut body = json!({"reason":name,"threadId":self.threads.active_id(),"stopId":id,"allThreadsStopped":true});
                    if let Some(text) = &diagnostic {
                        body["description"] = text.clone().into();
                    }
                    self.stop = Some(Stop::new(id, thread, inspection, reason, diagnostic));
                    self.channel.send(event("stopped", body))?;
                    break;
                }
            }
        }
        for _ in 0..MAX_OUTPUT_EVENTS {
            let Ok((category, text)) = self.channel.output.try_recv() else {
                break;
            };
            self.channel
                .send(event("output", json!({"category":category,"output":text})))?;
        }
        if finished {
            self.channel.control.detach();
            self.target = None;
            self.stop = None;
            self.channel.send(event("terminated", json!({})))?;
        }
        Ok(())
    }
}
