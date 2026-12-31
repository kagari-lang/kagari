use std::{thread, time::Instant};

use kagari::Runtime;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::debugger::{
    Breakpoint, BreakpointRule, DebugCommand, DebugEndpoint, DebugError, DebugEvent, DebugState,
    InspectQuery, InspectReply, Page, StopId, StopReason,
};

use super::{CALLS, Entry, FILE, N, SOURCE, SUM, WARMUPS, measure};

const STEPS: usize = 64;
const LENGTH: usize = 1 << 20;
const WIDTH: usize = 64;

// Use the first executable word originating inside a unique fixture expression,
// not an ordinal that might silently change meaning after lowering changes.
fn site(actor: &Runtime, expression: &str) -> Breakpoint {
    let start = SOURCE.find(expression).unwrap();
    let range = start..start + expression.len();
    let mut sites = Vec::new();
    actor
        .debug_sites(&CancellationToken::default(), |site, source, _| {
            if let Some(source) = source
                && source.uri == FILE
                && range.contains(&(source.span.start as usize))
            {
                sites.push(site);
            }
        })
        .unwrap();
    sites
        .into_iter()
        .min()
        .unwrap_or_else(|| panic!("missing site for {expression}"))
}

pub(super) fn run(case: &str, mut actor: Runtime, entry: Entry, batches: usize) {
    let endpoint = actor.listen_debugger();
    assert_eq!(endpoint.state(), DebugState::Listening);
    if case == "listening" {
        measure(actor, entry, batches);
        return;
    }
    endpoint.send(DebugCommand::Attach).unwrap();
    assert_eq!(endpoint.state(), DebugState::Attached);
    let target = match case {
        "attached" => {
            measure(actor, entry, batches);
            return;
        }
        "sparse" | "inspect" => site(&actor, "total + items"),
        "step" => site(&actor, "var total = 0"),
        "rules" => site(&actor, "total += i"),
        _ => panic!("unknown debugger case: {case}"),
    };
    let install = if case == "rules" {
        let mut stop = BreakpointRule::new(target);
        stop.condition = Some(format!("i == {}", N - 1));
        let mut log = BreakpointRule::new(target);
        log.condition = Some("i < 2".into());
        log.log_message = Some("i={i}".into());
        DebugCommand::SetBreakpointRules(vec![stop, log])
    } else {
        DebugCommand::SetBreakpoints(vec![target])
    };
    endpoint.send(install).unwrap();
    // Each side owns the object whose drop unblocks the other on failure.
    thread::scope(|scope| {
        scope.spawn(move || serve(endpoint, case, target, batches));
        measure(actor, entry, batches);
    });
}

fn stopped(endpoint: &DebugEndpoint, expected: StopReason) -> (StopId, Breakpoint) {
    let event = endpoint.recv().unwrap();
    let DebugEvent::Stopped {
        id,
        site,
        reason,
        frame_count,
        diagnostic,
        ..
    } = event
    else {
        panic!("unexpected event: {event:?}");
    };
    assert_eq!(reason, expected, "{diagnostic:?}");
    assert_eq!(frame_count, 1);
    assert!(diagnostic.is_none());
    (id, site)
}

fn serve(endpoint: DebugEndpoint, case: &str, target: Breakpoint, batches: usize) {
    let mut pages = Vec::new();
    for batch in 0..batches {
        let mut elapsed = [0; 2];
        for _ in 0..CALLS {
            if case == "rules" {
                for text in ["i=0", "i=1"] {
                    assert_eq!(
                        endpoint.recv().unwrap(),
                        DebugEvent::Output {
                            site: target,
                            text: text.into()
                        }
                    );
                }
            }
            let (mut id, hit) = stopped(&endpoint, StopReason::Breakpoint);
            assert_eq!(hit, target);
            if case == "step" {
                let mut previous = hit;
                for _ in 0..STEPS {
                    endpoint.send(DebugCommand::StepInto(id)).unwrap();
                    let (next, site) = stopped(&endpoint, StopReason::Step);
                    assert_ne!(next, id);
                    assert_ne!(site, previous);
                    previous = site;
                    id = next;
                }
            } else if case == "inspect" {
                inspect(&endpoint, id, hit, &mut elapsed);
            }
            endpoint.send(DebugCommand::Continue(id)).unwrap();
        }
        if case == "inspect" && batch >= WARMUPS {
            pages.push(elapsed);
        }
    }
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    for (sample, [first, last]) in pages.iter().enumerate() {
        println!("first_page,{sample},{CALLS},{first}");
        println!("last_page,{sample},{CALLS},{last}");
    }
}

fn inspect(endpoint: &DebugEndpoint, id: StopId, hit: Breakpoint, elapsed: &mut [u128; 2]) {
    let request = |query| endpoint.inspect(id, query).unwrap();
    let page = Page {
        start: 0,
        count: WIDTH,
    };
    let InspectReply::Stack { frames, total } = request(InspectQuery::Stack(page)) else {
        panic!("missing stack");
    };
    assert_eq!(total, 1);
    assert_eq!(frames[0].site, hit);
    let InspectReply::Variables { variables, .. } =
        request(InspectQuery::Locals { depth: 0, page })
    else {
        panic!("missing locals");
    };
    let local = |name| variables.iter().find(|v| v.name == name).unwrap();
    assert_eq!(local("total").value, SUM.to_string());
    let array = local("items");
    assert!(array.indexed);
    assert_eq!(array.children, LENGTH);
    for (ns, start) in elapsed.iter_mut().zip([0, LENGTH - WIDTH]) {
        let before = Instant::now();
        let reply = request(InspectQuery::Children {
            parent: array.handle,
            page: Page {
                start,
                count: WIDTH,
            },
            invoke_getters: false,
        });
        *ns += before.elapsed().as_nanos();
        let InspectReply::Variables { total, variables } = reply else {
            panic!("missing array page");
        };
        assert_eq!(total, LENGTH);
        assert_eq!(variables.len(), WIDTH);
        for (index, item) in (start..).zip(variables) {
            assert_eq!(item.name, format!("[{index}]"));
            let expected = if index == 0 {
                "11"
            } else if index == LENGTH - 1 {
                "23"
            } else {
                "7"
            };
            assert_eq!(item.value, expected);
        }
    }
}
