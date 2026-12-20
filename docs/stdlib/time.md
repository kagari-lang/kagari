# Time and tasks

**Draft for review.** [API index and notation](../standard-library-inventory.md#application-api-index)
· [Current task foundation](../standard-library-inventory.md#existing-task-foundation)
· [Provider lifecycle](../stdlib-expansion-plan.md#calls-cancellation-and-reload)

For a daily quest, map the wall timestamp to the player's calendar date.
For a 30-second cooldown, subtract two readings of the same monotonic clock.
Moving the wall clock across midnight can change the quest day without
ending the cooldown. Test these changes independently.

## Durations and clocks

```text
std::time
  Duration::from_secs(n: u64), Duration::from_millis(n: u64) -> Duration
  Duration::new(seconds: u64, nanos: u32) -> Result<Duration, TimeError>
  Duration { as_secs() -> u64, subsec_nanos() -> u32
             checked_add(other: Duration), checked_sub(other: Duration) -> Option<Duration> }
  Instant.checked_duration_since(earlier: Instant) -> Result<Duration, TimeError>
  Timestamp::from_unix(seconds: i64, nanos: u32) -> Result<Timestamp, TimeError>
  Timestamp { unix_seconds() -> i64, subsec_nanos() -> u32
              checked_add(span: Duration), checked_sub(span: Duration) -> Option<Timestamp> }
  Clock { monotonic_now() -> Instant, wall_now() -> Result<Timestamp, TimeError> }
```

Nanos are below one billion. Unix seconds round down, including before the
epoch. Duration is nonnegative. Never serialize Instant as a timestamp.
Reject cross-clock subtraction and reversed monotonic order. The host
supplies Clock. Pure arithmetic and parsing require no installed clock.

## Calendar and zones

```text
std::datetime
  Date::new(year: i32, month: u8, day: u8) -> Result<Date, DateError>
  Date { year() -> i32, month() -> u8, day() -> u8, weekday() -> Weekday
         add_days(n: i64) -> Result<Date, DateError>, days_since(base: Date) -> i64 }
  Time::new(hour: u8, minute: u8, second: u8, nanos: u32) -> Result<Time, DateError>
  DateTime::parse_rfc3339(text: String) -> Result<DateTime, DateError>
  DateTime::at_offset(instant: Timestamp, offset: Offset) -> Result<DateTime, DateError>
  DateTime { date() -> Date, time() -> Time, offset() -> Offset
             timestamp() -> Timestamp, to_rfc3339() -> String }
  ZoneDb.lookup(name: String) -> Result<Zone, ZoneError>
  Zone.at(instant: Timestamp) -> Result<DateTime, ZoneError>
  Zone.resolve(date: Date, time: Time) -> Result<LocalTime, ZoneError>
  LocalTime = Unique(DateTime) | Ambiguous(DateTime, DateTime) | Gap
```

Start with Gregorian dates, UTC and checked minute offsets. Reject
invalid dates, leap-second input and missing offsets in the instant parser.
ISO date-only parsing stays separate. A calendar day is not guaranteed
to be 24 elapsed hours. Named zones use separately selected, versioned
rules. Return both candidates in chronological order during an overlap.
Never choose the machine's local zone implicitly.

## Timers and composition

```text
std::timer
  sleep(span: Duration) -> Future<()>
  sleep_until(when: Instant) -> Future<Result<(), TimeError>>
  timeout<T>(span: Duration, work: Future<T>) -> Future<Result<T, Timeout>>
  interval(period: Duration) -> Result<Interval, TimeError>
  Interval.tick() -> Future<Instant>
  Interval.close() -> ()

std::task
  Concurrency::new(count: u64) -> Result<Concurrency, TaskError>
  join_all<T>(inputs: [Future<T>], concurrency: Concurrency) -> Future<[T]>
  try_join_all<T,E>(inputs: [Future<Result<T,E>>], concurrency: Concurrency)
      -> Future<Result<[T],E>>
  race<T>(left: Future<T>, right: Future<T>) -> Future<T>
  select<A,B>(left: Future<A>, right: Future<B>) -> Future<Either<A,B>>
```

* Start deadlines at first drive, using the provider's monotonic clock.
  A zero timeout expires before starting work. Initial interval tick is
  one period later. Skip missed ticks and disallow overlapping waits.
  Reject zero periods. Closing an interval retires a pending wait through
  the existing cancellation path.
* First implement sleep and timeout, then ordered fan-in and racing.
  Snapshot the input list on first drive. Validate a positive concurrency
  count once at construction. Empty input completes with an empty array.
  Preserve input order independent of completion order. Start each cold
  Future once. Validate duplicate or already driven inputs through the
  existing Future admission rules. Clean up partial startup.
* Use the existing [structured join rules](../spec/execution.md#structured-two-input-composition)
  for cancellation and cleanup. First observed failure stops admission.
  For simultaneous ready results use input order. Select returns which
  input won. Both race and select retire the losing owned wait. A timeout
  does not cancel another owner's Task. Never wrap an engine trap as Timeout.
* The output has exactly the input length. Use a fixed array to avoid
  adding a collections dependency to [std::task](../../library/std/std/task.kgr).
  Keep the existing pair combinators in Core and share wait cleanup.
  For a generic result do not expose a partially initialized array.

## Channels and asynchronous streams

Introduce these with [network drivers](services.md#networks-and-drivers).
They require cancellable waits, bounded queues and deterministic cleanup.

```text
std::channel
  bounded<T>(capacity: u64) -> Result<(Sender<T>, Receiver<T>), ChannelError>
  Sender.send(item: T) -> Future<Result<(), SendError<T>>>
  Receiver.recv() -> Future<Option<T>>
  Sender.close(), Receiver.close() -> ()
  oneshot<T>() -> (OnceSender<T>, OnceReceiver<T>)
  broadcast<T>(capacity: u64) -> Result<Broadcast<T>, ChannelError>

std::sync
  Semaphore::new(permits: u64) -> Result<Semaphore, SyncError>
  Semaphore.acquire() -> Future<Result<Permit, SyncError>>
  Permit.release() -> ()
  Notify.wait() -> Future<()>
  Notify.wake_one(), Notify.wake_all() -> ()

std::stream
  Stream<T,E>.next() -> Future<Result<Option<T>, E>>
  Stream<T,E>.close() -> Future<Result<(), E>>
```

Keep arbitrary Script values within one actor. Cross-actor transports
accept owned, explicitly converted messages. A full queue suspends send.
Closing the send side drains buffered messages then yields None. Closing
the receive side wakes senders with their unaccepted item. Broadcast
consumers observe lag explicitly. A single notification may be retained.
Permits are released once on completion or cancellation. Allow only one
outstanding pull per stream. A stream reports errors separately from EOF.
Exercise shutdown, producer failure and a late completion after reload.
