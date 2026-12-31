use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use super::*;

const SITE: Breakpoint = Breakpoint {
    image_id: 1,
    body_index: 0,
    pc: 2,
};

#[test]
fn receiver_cannot_consume_a_reattached_sessions_output() {
    let (_controller, endpoint) = DebugController::listen(InspectPolicy::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    let output = DebugEvent::Output {
        site: SITE,
        text: "new session".into(),
    };
    thread::scope(|scope| {
        let old = scope.spawn(|| endpoint.recv());
        let start = Instant::now();
        loop {
            let mut inbox = endpoint.0.lock();
            // With no rules or step this weak reference can only belong to
            // recv. Hold the lock through both transitions and publication.
            if Arc::weak_count(&inbox.session) != 0 {
                inbox.reset(DebugState::Listening);
                inbox.state = DebugState::Attached;
                inbox.output.push_back(output.clone());
                endpoint.0.changed.notify_all();
                break;
            }
            drop(inbox);
            if start.elapsed() > Duration::from_secs(5) {
                endpoint.close();
                panic!("receiver did not bind its session");
            }
            thread::yield_now();
        }
        assert_eq!(old.join().unwrap(), Err(DebugError::NotAttached));
    });
    assert_eq!(endpoint.try_recv(), Ok(Some(output)));
}

fn installed(rules: Vec<BreakpointRule>) -> (Box<DebugController>, DebugEndpoint) {
    let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpointRules(rules))
        .unwrap();
    controller.sync_frames(1).unwrap();
    (controller, endpoint)
}

#[test]
fn partial_replacement_tracks_hits_only_in_the_same_attachment() {
    let mut rule = BreakpointRule::new(SITE);
    rule.counter_id = Some(7);
    rule.hit_condition = Some(HitCondition::Equal(2));
    let (mut controller, endpoint) = installed(vec![rule.clone()]);
    let cancel = CancellationToken::default();
    let mut visit = || {
        controller
            .before_instruction(SITE, 1, &cancel, |_| unreachable!(), |_| unreachable!())
            .unwrap()
    };
    assert!(visit().is_none());
    let other = BreakpointRule::new(Breakpoint {
        pc: SITE.pc + 1,
        ..SITE
    });
    endpoint
        .send(DebugCommand::SetBreakpointRules(vec![other, rule.clone()]))
        .unwrap();
    let stop = visit().expect("unchanged second hit");
    assert!(endpoint.is_current(stop.id));
    endpoint.send(DebugCommand::Detach).unwrap();
    assert!(!endpoint.is_current(stop.id));
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpointRules(vec![rule]))
        .unwrap();
    assert!(visit().is_none());
    assert!(visit().is_some());
}

#[test]
fn one_visit_charges_only_evaluated_actions_but_counts_every_rule() {
    let mut first = BreakpointRule::new(SITE);
    first.hit_condition = Some(HitCondition::Equal(1));
    first.condition = Some("true".into());
    first.log_message = Some("log".into());
    let mut second = first.clone();
    second.hit_condition = Some(HitCondition::Equal(2));
    let mut rules = vec![second.clone(); MAX_HIT_EVALUATIONS];
    rules.extend(vec![first; MAX_HIT_EVALUATIONS]);
    rules.push(second);
    let (mut controller, endpoint) = installed(rules);
    let cancel = CancellationToken::default();
    let mut calls = 0;
    let stop = controller
        .before_instruction(
            SITE,
            1,
            &cancel,
            |_| {
                calls += 1;
                Ok(calls == MAX_HIT_EVALUATIONS)
            },
            |_| panic!("log exceeded the shared condition and interpolation limit"),
        )
        .unwrap()
        .unwrap();
    assert_eq!(calls, MAX_HIT_EVALUATIONS);
    assert!(matches!(endpoint.try_recv(), Ok(Some(DebugEvent::Stopped {
        reason: StopReason::Diagnostic, diagnostic: Some(message), ..
    })) if message == HIT_BUDGET));
    endpoint.send(DebugCommand::Continue(stop.id)).unwrap();
    // The trailing rule must also have counted the first visit. Otherwise
    // just the leading 16 false conditions would run, with no diagnostic.
    let next = controller
        .before_instruction(SITE, 1, &cancel, |_| Ok(false), |_| unreachable!())
        .unwrap()
        .unwrap();
    assert!(matches!(endpoint.try_recv(), Ok(Some(DebugEvent::Stopped {
        id, reason: StopReason::Diagnostic, diagnostic: Some(message), ..
    })) if id == next.id && message == HIT_BUDGET));
}

#[test]
fn log_bytes_are_bounded_per_visit_even_when_the_queue_has_space() {
    let mut log = BreakpointRule::new(SITE);
    log.log_message = Some("{value}".into());
    let allowed = MAX_HIT_OUTPUT_BYTES / MAX_TEXT;
    let (mut controller, endpoint) = installed(vec![log; allowed + 1]);
    let cancel = CancellationToken::default();
    let text = "x".repeat(MAX_TEXT);
    let stop = controller
        .before_instruction(SITE, 1, &cancel, |_| unreachable!(), |_| Ok(text.clone()))
        .unwrap()
        .unwrap();
    for _ in 0..allowed {
        assert_eq!(
            endpoint.try_recv(),
            Ok(Some(DebugEvent::Output {
                site: SITE,
                text: text.clone()
            }))
        );
    }
    assert!(matches!(endpoint.try_recv(), Ok(Some(DebugEvent::Stopped {
        id, reason: StopReason::Diagnostic, diagnostic: Some(message), ..
    })) if id == stop.id && message == HIT_BUDGET));
    assert_eq!(endpoint.try_recv(), Ok(None));
}

#[test]
fn cancellation_wins_over_false_errors_output_and_session_loss() {
    for detach in [false, true] {
        for result in [
            Some(Ok(false)),
            Some(Ok(true)),
            Some(Err("condition")),
            None,
        ] {
            for log_error in [false, true] {
                let mut rule = BreakpointRule::new(SITE);
                rule.condition = Some("true".into());
                rule.log_message = Some("log".into());
                let (mut controller, endpoint) = installed(vec![rule]);
                let cancel = CancellationToken::default();
                let interrupt = || {
                    cancel.cancel();
                    if detach {
                        endpoint.send(DebugCommand::Detach).unwrap();
                        endpoint.send(DebugCommand::Attach).unwrap();
                    }
                };
                let outcome = controller.before_instruction(
                    SITE,
                    1,
                    &cancel,
                    |_| {
                        if let Some(result) = result {
                            interrupt();
                            return result.map_err(String::from);
                        }
                        Ok(true)
                    },
                    |_| {
                        assert!(result.is_none(), "interpolated after cancellation");
                        interrupt();
                        if log_error {
                            Err("log".into())
                        } else {
                            Ok("output".into())
                        }
                    },
                );
                assert!(matches!(outcome, Err(Cancelled)));
                assert_eq!(endpoint.try_recv(), Ok(None));
            }
        }
    }
}

#[test]
fn sparse_index_never_matches_another_definition_or_word() {
    let site = Breakpoint {
        image_id: 7,
        body_index: 2,
        pc: 13,
    };
    let index = BreakpointIndex::new(vec![site, site]).unwrap();
    assert!(index.contains(site));
    assert!(!index.contains(Breakpoint {
        image_id: 8,
        ..site
    }));
    assert!(!index.contains(Breakpoint {
        body_index: 3,
        ..site
    }));
    assert!(!index.contains(Breakpoint { pc: 12, ..site }));
    assert!(matches!(
        BreakpointIndex::new(vec![site; MAX_BREAKPOINTS + 1]),
        Err(DebugError::TooManyBreakpoints)
    ));
}

#[test]
fn invalidate_in_flight_query_without_waiting_for_a_callback() {
    for cancel_drive in [true, false] {
        let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
        let endpoint = Arc::new(endpoint);
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint.send(DebugCommand::Pause).unwrap();
        let cancel = CancellationToken::default();
        let site = Breakpoint {
            image_id: 7,
            body_index: 1,
            pc: 0,
        };
        let stop = controller
            .before_instruction(site, 1, &cancel, |_| unreachable!(), |_| unreachable!())
            .unwrap()
            .unwrap();
        let id = stop.id;
        let (started, entered) = mpsc::channel();
        let (finish, pending) = mpsc::channel();
        let token = cancel.clone();
        let actor = thread::spawn(move || {
            stop.serve(
                &token,
                &mut (),
                |_, _| {
                    started.send(()).unwrap();
                    pending.recv().unwrap();
                    Ok(())
                },
                |_, ()| panic!("invalidated request reached commit"),
            )
        });
        let client = endpoint.clone();
        let request = thread::spawn(move || client.inspect(id, InspectQuery::ReleaseHandles));
        entered.recv().unwrap();
        assert_eq!(
            endpoint
                .inspect(id, InspectQuery::ReleaseHandles)
                .unwrap_err(),
            DebugError::Busy
        );
        if cancel_drive {
            cancel.cancel();
        } else {
            endpoint.close();
        }
        assert_eq!(request.join().unwrap().unwrap_err(), DebugError::StaleStop);
        finish.send(()).unwrap();
        assert_eq!(actor.join().unwrap().is_err(), cancel_drive);
    }
}

#[test]
fn saturated_log_queue_does_not_lose_the_stop_or_block_detach() {
    let site = Breakpoint {
        image_id: 1,
        body_index: 0,
        pc: 2,
    };
    let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    let mut log = BreakpointRule::new(site);
    log.log_message = Some("log".into());
    endpoint
        .send(DebugCommand::SetBreakpointRules(vec![log]))
        .unwrap();
    let token = CancellationToken::default();
    let message = "界".repeat(MAX_TEXT);
    for _ in 0..=MAX_OUTPUT_EVENTS {
        assert!(
            controller
                .before_instruction(site, 1, &token, |_| unreachable!(), |_| Ok(message.clone()))
                .unwrap()
                .is_none()
        );
    }
    endpoint.send(DebugCommand::Pause).unwrap();
    let stop = controller
        .before_instruction(site, 1, &token, |_| unreachable!(), |_| Ok(message.clone()))
        .unwrap()
        .unwrap();
    let id = stop.id;
    let (done, released) = mpsc::channel();
    let worker = thread::spawn(move || {
        let step = stop
            .serve(
                &token,
                &mut (),
                |_, query| {
                    assert!(matches!(query, InspectQuery::ReleaseHandles));
                    Ok(())
                },
                |_, ()| Ok(InspectReply::Updated),
            )
            .unwrap();
        assert!(step.is_none());
        done.send(()).unwrap();
    });
    // The reply is sent under the mailbox lock. Acquiring it afterwards
    // proves serve has entered its wait, without draining either queue.
    assert!(matches!(
        endpoint.inspect(id, InspectQuery::ReleaseHandles),
        Ok(InspectReply::Updated)
    ));
    let inbox = endpoint.0.lock();
    assert_eq!(inbox.output.len(), MAX_OUTPUT_EVENTS);
    assert!(matches!(inbox.event, Some(DebugEvent::Stopped { id: hit, .. }) if hit == id));
    let Some(DebugEvent::Output { text, .. }) = inbox.output.front() else {
        panic!()
    };
    assert_eq!(text, &message[..message.floor_char_boundary(MAX_TEXT)]);
    drop(inbox);
    endpoint.send(DebugCommand::Detach).unwrap();
    released.recv_timeout(Duration::from_secs(5)).unwrap();
    worker.join().unwrap();
    assert_eq!(endpoint.state(), DebugState::Listening);
    endpoint.send(DebugCommand::Attach).unwrap();
    assert_eq!(endpoint.try_recv(), Ok(None));
    assert_eq!(
        endpoint.send(DebugCommand::Continue(id)),
        Err(DebugError::StaleStop)
    );
}

#[test]
fn disconnect_releases_a_stop_with_a_full_event_slot() {
    for close in [false, true] {
        let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint.send(DebugCommand::Pause).unwrap();
        let site = Breakpoint {
            image_id: 1,
            body_index: 2,
            pc: 3,
        };
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let cancel = CancellationToken::default();
                let stop = controller
                    .before_instruction(site, 1, &cancel, |_| unreachable!(), |_| unreachable!())
                    .unwrap()
                    .unwrap();
                stop.serve(
                    &cancel,
                    &mut (),
                    |_, _| unreachable!(),
                    |_, ()| unreachable!(),
                )
                .unwrap();
            });
            let mut inbox = endpoint.0.lock();
            while inbox.event.is_none() {
                inbox = endpoint.0.wait(inbox);
            }
            let id = inbox.stopped.unwrap();
            drop(inbox);
            if close {
                endpoint.close();
                assert_eq!(endpoint.try_recv(), Err(DebugError::Closed));
            } else {
                endpoint.send(DebugCommand::Detach).unwrap();
                endpoint.send(DebugCommand::Attach).unwrap();
                assert_eq!(endpoint.try_recv(), Ok(None));
                assert_eq!(
                    endpoint.send(DebugCommand::Continue(id)),
                    Err(DebugError::StaleStop)
                );
            }
            worker.join().unwrap();
        });
    }
}
