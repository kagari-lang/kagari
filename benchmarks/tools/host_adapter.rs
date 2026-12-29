//! Standalone protocol experiment, not Kagari code or an arity reproducer.
//! rustc --edition 2024 --test -D warnings benchmarks/tools/host_adapter.rs -o target/host_adapter_tests.exe
//! The harness supplies already paired plan entries and handle arguments. One
//! registry/schema, durable slots only, and a two-handle reply stand in for the VM.

use std::panic::{AssertUnwindSafe, catch_unwind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Handle {
    actor: u8,
    slot: usize,
    generation: u8,
    readonly: bool,
}

const A: Handle = Handle {
    actor: 1,
    slot: 0,
    generation: 1,
    readonly: false,
};
const VIEW: Handle = Handle {
    readonly: true,
    ..A
};
const B: Handle = Handle { slot: 1, ..A };
const C: Handle = Handle { slot: 2, ..A };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Opaque,
    Shared,
    Unique,
}

use Mode::{Opaque, Shared, Unique};

type Argument = (Handle, Mode);
type Reply = [Handle; 2];
type Outcome<T> = Result<T, Fault>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Capacity,
    Foreign,
    Stale,
    Readonly,
    Conflict,
    Decode,
    Encode,
    Trap,
    Cancelled,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Free,
    Readers(u32),
    Writer,
}

#[derive(Default)]
struct Store {
    states: [State; 3],
    values: [i32; 3],
}

// All nested frames share this failure, but the next outer call borrows only
// the store. No explicit reset is needed on early return or unwind.
struct Activation<'store> {
    store: &'store mut Store,
    terminal: Option<Fault>,
}

impl Activation<'_> {
    fn check(&self) -> Outcome<()> {
        self.terminal.map_or(Ok(()), Err)
    }
}

impl Store {
    fn activate(&mut self) -> Activation<'_> {
        Activation {
            store: self,
            terminal: None,
        }
    }

    fn live(&self, h: Handle) -> Outcome<usize> {
        if h.actor != 1 {
            return Err(Fault::Foreign);
        }
        if h.generation != 1 || h.slot >= self.states.len() {
            return Err(Fault::Stale);
        }
        Ok(h.slot)
    }

    fn transferable(&self, h: Handle) -> Outcome<()> {
        if self.states[self.live(h)?] != State::Free {
            return Err(Fault::Conflict);
        }
        Ok(())
    }
}

// Choose storage before the first acquisition. Never spill after changing a slot.
enum Log {
    Inline(Option<Argument>),
    Many(Vec<Argument>),
}

impl Log {
    fn new(count: usize) -> Outcome<Self> {
        if count <= 1 {
            return Ok(Self::Inline(None));
        }
        let mut log = Vec::new();
        log.try_reserve_exact(count).map_err(|_| Fault::Capacity)?;
        Ok(Self::Many(log))
    }

    fn active(&self) -> &[Argument] {
        match self {
            Self::Inline(one) => one.as_slice(),
            Self::Many(many) => many,
        }
    }
}

struct Frame<'a, 'store> {
    cx: &'a mut Activation<'store>,
    log: Log,
}

impl<'a, 'store> Frame<'a, 'store> {
    fn admit(cx: &'a mut Activation<'store>, args: &[Argument]) -> Outcome<Self> {
        let count = args.iter().filter(|(_, mode)| *mode != Opaque).count();
        let mut frame = Self {
            cx,
            log: Log::new(count)?,
        };
        for &(h, mode) in args {
            let slot = frame.cx.store.live(h)?;
            let state = &mut frame.cx.store.states[slot];
            let next = match (*state, mode) {
                (_, Opaque) => continue,
                (_, Unique) if h.readonly => return Err(Fault::Readonly),
                (State::Free, Unique) => State::Writer,
                (State::Free, Shared) => State::Readers(1),
                (State::Readers(n), Shared) => {
                    State::Readers(n.checked_add(1).ok_or(Fault::Conflict)?)
                }
                _ => return Err(Fault::Conflict),
            };
            match &mut frame.log {
                Log::Inline(one) => {
                    assert!(one.is_none());
                    *one = Some((h, mode));
                }
                Log::Many(many) => {
                    assert!(many.len() < many.capacity());
                    many.push((h, mode));
                }
            }
            *state = next;
        }
        Ok(frame)
    }

    fn edit<R>(&mut self, h: Handle, f: impl FnOnce(&mut i32) -> R) -> Outcome<R> {
        self.cx.check()?;
        if !self.log.active().contains(&(h, Unique)) {
            return Err(Fault::Conflict);
        }
        Ok(f(&mut self.cx.store.values[h.slot]))
    }
}

impl Drop for Frame<'_, '_> {
    fn drop(&mut self) {
        for &(h, mode) in self.log.active().iter().rev() {
            let state = &mut self.cx.store.states[h.slot];
            *state = match (*state, mode) {
                (State::Writer, Unique) | (State::Readers(1), Shared) => State::Free,
                (State::Readers(n), Shared) if n > 1 => State::Readers(n - 1),
                _ => panic!("unbalanced release"),
            };
        }
    }
}

fn call(
    cx: &mut Activation<'_>,
    args: &[Argument],
    dst: &mut Reply,
    run: impl FnOnce(&mut Frame<'_, '_>) -> Outcome<Reply>,
) -> Outcome<()> {
    cx.check()?;
    let mut frame = Frame::admit(cx, args)?;
    let result = run(&mut frame);
    frame.cx.check()?;
    let reply = result?;
    for h in reply {
        frame.cx.store.transferable(h)?;
    }
    drop(frame);
    *dst = reply;
    Ok(())
}

// A non-reentrant method has no reservation log. The exclusive Rust borrow
// itself excludes nested use during the body, but not during either codec.
fn method(
    cx: &mut Activation<'_>,
    receiver: Handle,
    dst: &mut i32,
    decode: impl FnOnce(&mut Activation<'_>) -> Outcome<i32>,
    body: impl FnOnce(&mut i32, i32) -> i32,
    encode: impl FnOnce(&mut Activation<'_>, i32) -> Outcome<i32>,
) -> Outcome<()> {
    cx.check()?;
    let input = decode(cx);
    cx.check()?;
    let input = input?;
    let slot = cx.store.live(receiver)?;
    if receiver.readonly {
        return Err(Fault::Readonly);
    }
    if cx.store.states[slot] != State::Free {
        return Err(Fault::Conflict);
    }
    let output = body(&mut cx.store.values[slot], input);
    let result = encode(cx, output);
    cx.check()?;
    *dst = result?;
    Ok(())
}

// Independent oracle: compare ordered pairs of valid inputs, without counters,
// the admission code, or a release algorithm. Readonly is not part of identity.
fn pairwise(args: &[Argument]) -> Outcome<()> {
    for (i, &(h, mode)) in args.iter().enumerate() {
        if mode == Unique && h.readonly {
            return Err(Fault::Readonly);
        }
        for &(other, prior) in &args[..i] {
            if h.slot == other.slot
                && matches!((prior, mode), (Unique, Unique | Shared) | (Shared, Unique))
            {
                return Err(Fault::Conflict);
            }
        }
    }
    Ok(())
}

#[test]
fn nested_admission_matches_ordered_pairs_and_restores_exact_outer_state() {
    let cases: Vec<_> = [A, VIEW, B]
        .into_iter()
        .flat_map(|h| [Opaque, Shared, Unique].map(|mode| (h, mode)))
        .collect();
    let mut store = Store::default();
    for &outer in &cases {
        let mut cx = store.activate();
        if pairwise(&[outer]).is_err() {
            assert_eq!(Frame::admit(&mut cx, &[outer]).err(), Some(Fault::Readonly));
            continue;
        }
        let parent = Frame::admit(&mut cx, &[outer]).unwrap();
        let before = parent.cx.store.states;
        for &first in &cases {
            for &second in &cases {
                let args = [outer, first, second];
                let result = Frame::admit(parent.cx, &args[1..]).map(|child| {
                    let count = args[1..].iter().filter(|(_, m)| *m != Opaque).count();
                    assert_eq!(child.log.active().len(), count);
                    assert_eq!(matches!(child.log, Log::Inline(_)), count < 2);
                });
                assert_eq!(result, pairwise(&args), "{args:?}");
                assert_eq!(parent.cx.store.states, before, "{args:?}");
            }
        }
        drop(parent);
        assert_eq!(store.states, [State::Free; 3]);
    }
}

#[test]
fn admission_failure_never_starts_callback_or_leaks_a_prefix() {
    assert!(matches!(Log::new(usize::MAX), Err(Fault::Capacity)));
    let mut store = Store::default();
    let mut dst = [C; 2];
    for (bad, fault) in [
        ((Handle { actor: 2, ..B }, Opaque), Fault::Foreign),
        ((Handle { generation: 0, ..B }, Shared), Fault::Stale),
        ((VIEW, Unique), Fault::Readonly),
        ((A, Shared), Fault::Conflict),
    ] {
        let result = call(&mut store.activate(), &[(A, Unique), bad], &mut dst, |_| {
            panic!("entered")
        });
        assert_eq!(result, Err(fault));
        assert_eq!(store.states, [State::Free; 3]);
        assert_eq!(dst, [C; 2]);
    }
}

#[test]
fn neither_accessors_nor_inner_unwind_end_the_outer_reservation() {
    let mut store = Store::default();
    let mut dst = [A; 2];
    call(&mut store.activate(), &[(A, Unique)], &mut dst, |parent| {
        parent.edit(A, |n| *n += 1)?;
        let mut inner = [C; 2];
        let conflict = call(
            parent.cx,
            &[(B, Shared), (VIEW, Shared)],
            &mut inner,
            |_| panic!("entered"),
        );
        assert_eq!(conflict, Err(Fault::Conflict));
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _ = call(
                parent.cx,
                &[(B, Unique), (C, Shared)],
                &mut inner,
                |child| {
                    child.edit(B, |n| *n += 4)?;
                    panic!("provider unwind");
                },
            );
        }));
        assert!(panic.is_err());
        assert_eq!(inner, [C; 2]);
        assert_eq!(
            parent.cx.store.states,
            [State::Writer, State::Free, State::Free]
        );
        parent.edit(A, |n| *n += 2)?;
        Ok([B, C])
    })
    .unwrap();
    assert_eq!(dst, [B, C]);
    assert_eq!(store.values, [3, 4, 0]);
    assert_eq!(store.states, [State::Free; 3]);
}

#[test]
fn early_release_and_incremental_publication_each_break_reply_validation() {
    let mut store = Store::default();
    let mut dst = [C; 2];
    let args = [(A, Unique), (VIEW, Opaque)];
    let reply = [B, VIEW];
    let result = call(&mut store.activate(), &args, &mut dst, |frame| {
        frame.edit(A, |n| *n += 1)?;
        assert_eq!(frame.edit(VIEW, |_| ()), Err(Fault::Conflict));
        Ok(reply)
    });
    assert_eq!(result, Err(Fault::Conflict));
    assert_eq!(dst, [C; 2]);
    assert_eq!(store.values[0], 1);

    // Deliberately wrong: free first, then check the whole reply.
    let mut cx = store.activate();
    drop(Frame::admit(&mut cx, &args).unwrap());
    assert!(reply.into_iter().all(|h| cx.store.transferable(h).is_ok()));

    // Deliberately wrong: keep reservations but expose each valid leaf.
    let frame = Frame::admit(&mut cx, &args).unwrap();
    let mut partial = dst;
    let result = partial.iter_mut().zip(reply).try_for_each(|(place, h)| {
        frame.cx.store.transferable(h)?;
        *place = h;
        Ok(())
    });
    assert_eq!(result, Err(Fault::Conflict));
    assert_eq!(partial, [B, C]);
}

#[test]
fn swallowed_nested_cancellation_beats_success_and_retires_both_logs() {
    let mut store = Store::default();
    let mut dst = [B; 2];
    let result = call(&mut store.activate(), &[(A, Unique)], &mut dst, |parent| {
        let mut inner = [A; 2];
        let result = call(parent.cx, &[(B, Unique)], &mut inner, |child| {
            child.edit(B, |n| *n = 9)?;
            child.cx.terminal = Some(Fault::Cancelled);
            Err(Fault::Trap)
        });
        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(inner, [A; 2]);
        assert_eq!(parent.edit(A, |n| *n = 8), Err(Fault::Cancelled));
        for h in [B, A, Handle { actor: 2, ..B }] {
            let again = call(parent.cx, &[(h, Unique)], &mut inner, |_| {
                panic!("second callback")
            });
            assert_eq!(again, Err(Fault::Cancelled));
            let mut result = -1;
            let again = method(
                parent.cx,
                h,
                &mut result,
                |_| panic!("decoded"),
                |_, _| panic!("entered"),
                |_, _| panic!("encoded"),
            );
            assert_eq!(again, Err(Fault::Cancelled));
            assert_eq!(result, -1);
        }
        assert_eq!(inner, [A; 2]);
        assert_eq!(
            parent.cx.store.states,
            [State::Writer, State::Free, State::Free]
        );
        Ok([C; 2])
    });
    assert_eq!(result, Err(Fault::Cancelled));
    assert_eq!(dst, [B; 2]);
    assert_eq!(store.values, [0, 9, 0]);
    assert_eq!(store.states, [State::Free; 3]);

    call(&mut store.activate(), &[(B, Unique)], &mut dst, |next| {
        next.edit(B, |n| *n += 1)?;
        Ok([C; 2])
    })
    .unwrap();
    assert_eq!(dst, [C; 2]);
    assert_eq!(store.values, [0, 10, 0]);
    assert_eq!(store.states, [State::Free; 3]);
}

#[test]
fn cancellation_during_decode_precedes_receiver_checks_and_mutation() {
    let mut store = Store::default();
    for receiver in [A, Handle { generation: 0, ..A }] {
        let mut dst = -1;
        let result = method(
            &mut store.activate(),
            receiver,
            &mut dst,
            |cx| {
                swallow_cancellation(cx);
                Ok(7)
            },
            |n, input| {
                *n += input;
                *n
            },
            |_, value| Ok(value),
        );
        assert_eq!(store.values, [0; 3]);
        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(dst, -1);
        assert_eq!(store.states, [State::Free; 3]);
    }
}

fn swallow_cancellation(cx: &mut Activation<'_>) {
    let mut inner = [A; 2];
    let cancelled = call(cx, &[(B, Unique)], &mut inner, |child| {
        child.cx.terminal = Some(Fault::Cancelled);
        Ok([C; 2])
    });
    assert_eq!(cancelled, Err(Fault::Cancelled));
    assert_eq!(inner, [A; 2]);
}

#[test]
fn cancellation_during_encode_keeps_the_edit_but_blocks_publication() {
    let mut store = Store::default();
    let mut dst = -1;
    let result = method(
        &mut store.activate(),
        A,
        &mut dst,
        |_| Ok(3),
        |n, input| {
            *n += input;
            *n
        },
        |cx, value| {
            swallow_cancellation(cx);
            Ok(value)
        },
    );
    assert_eq!(result, Err(Fault::Cancelled));
    assert_eq!((store.values, dst), ([3, 0, 0], -1));
    assert_eq!(store.states, [State::Free; 3]);
}

#[test]
fn method_codecs_can_call_back_but_only_the_body_can_commit_its_edit() {
    let mut store = Store::default();
    let mut dst = -1;
    let add = |n: &mut i32, input| {
        *n += input;
        *n
    };
    let convert = |cx: &mut Activation<'_>| {
        let mut dst = [A; 2];
        call(cx, &[(A, Unique)], &mut dst, |frame| {
            frame.edit(A, |n| *n += 1)?;
            Ok([B, C])
        })
    };
    let before = method(
        &mut store.activate(),
        A,
        &mut dst,
        |s| {
            convert(s)?;
            Err(Fault::Decode)
        },
        |_, _| panic!("entered"),
        |_, _| panic!("encoded"),
    );
    assert_eq!(before, Err(Fault::Decode));
    assert_eq!((store.values[0], dst), (1, -1));
    let after = method(
        &mut store.activate(),
        A,
        &mut dst,
        |s| {
            convert(s)?;
            Ok(3)
        },
        add,
        |s, n| {
            assert_eq!(n, 5);
            convert(s)?;
            Err(Fault::Encode)
        },
    );
    assert_eq!(after, Err(Fault::Encode));
    assert_eq!((store.values[0], dst), (6, -1));
    method(
        &mut store.activate(),
        A,
        &mut dst,
        |_| Ok(2),
        add,
        |_, n| Ok(n),
    )
    .unwrap();
    assert_eq!((store.values[0], dst), (8, 8));
}
