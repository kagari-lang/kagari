export const workerCases = [
  'wasm-infinite-stop-reset-recovery',
  'diagnostics-lossless-results-trap-order',
  'cumulative-output-message-and-byte-bounds',
  'response-backpressure',
  'worker-admission-stale-generations',
  'client-drops-retired-and-duplicate-replies',
  'waiting-parks-and-reset-replaces',
  'stop-reset-nonyielding-compile-setup',
  'stop-reset-pending-import-setup',
  'fatal-drive-fresh-instance',
  'malformed-adapter-fresh-instance',
];

// Serialized into a real Chrome page; production modules/Worker/WASM are fetched
// from the self-owned immutable server. Boundary wrappers never replace execution.
export async function workerCase(name) {
  const { PlaygroundClient } = await import('/kagari/wasm/playground/client.js');
  const { LIMITS, VERSION, byteLength } = await import('/kagari/wasm/playground/protocol.js');
  const equal = (actual, expected, label) => {
    if (JSON.stringify(actual) !== JSON.stringify(expected)) throw new Error(`${label}: ${JSON.stringify(actual)} != ${JSON.stringify(expected)}`);
  };
  const check = (condition, label) => { if (!condition) throw new Error(label); };
  const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const until = async (predicate, label) => {
    const deadline = performance.now() + 12_000;
    while (!predicate()) {
      if (performance.now() > deadline) throw new Error(`Timed out: ${label}`);
      await delay(10);
    }
  };
  const clients = [];
  const workers = [];
  const events = [];
  const boundaries = [];
  const NativeWorker = window.Worker;
  window.Worker = class extends NativeWorker {
    constructor(...args) {
      super(...args);
      this.addEventListener('message', ({ data }) => {
        if (data?.fixtureBoundary) boundaries.push(data);
      });
    }
  };
  window.wb04Trace = [];
  const trace = (event) => {
    if (window.wb04Trace.length < 80) window.wb04Trace.push({ type: event.type, worker: event.workerGeneration, run: event.runGeneration, sequence: event.sequence,
      status: event.response?.status, outputCount: event.response?.output.length, truncated: event.response?.output_truncated, error: event.response?.error?.code, message: event.message });
  };
  const make = (options = {}) => {
    const client = new PlaygroundClient({ onEvent: (event) => { events.push(event); trace(event); }, ...options });
    clients.push(client);
    return client;
  };
  const output = (selected = events) => selected.flatMap((event) => event.response?.output ?? []);
  const assertResult = (event, value = '42') => {
    equal(event.type, 'result', 'terminal kind');
    equal(event.response.status, 'complete', 'successful execution');
    equal(event.response.result, { tag: 'i32', value }, 'owned result');
  };
  try {
    if (name === 'wasm-infinite-stop-reset-recovery') {
      const client = make({ workerURL: '/kagari/wasm/fixtures/drive-boundary.js' });
      const source = 'use std::io::print; fn main() { val retained = ["rooted 😀"]; print(retained[0]); while !retained[0].is_empty() {} }';
      let ticks = 0;
      const timer = setInterval(() => { ticks += 1; }, 5);
      try {
        for (const action of ['stop', 'reset']) {
          boundaries.length = 0;
          events.length = 0;
          const generation = client.workerGeneration;
          const run = client.run(source);
          let busy = 0;
          for (let index = 0; index < 100; index += 1) {
            try { client.run('fn main() {}'); } catch (error) { if (/busy/u.test(error.message)) busy += 1; }
          }
          equal(busy, 100, 'bounded admission before posting');
          await until(() => boundaries.some((item) => item.fixtureBoundary === 'drive-entered'), 'real WASM drive entry');
          const before = ticks;
          await delay(100);
          check(ticks - before >= 3, 'main event loop remains responsive during WASM execution');
          check(!boundaries.some((item) => item.fixtureBoundary === 'drive-returned'), 'actual infinite WASM drive must not return');
          equal(output(), [], 'prints cannot flush while drive is executing');
          if (action === 'stop') client.hardStop();
          else equal((await client.reset()).response.status, 'idle', 'reset returns without a worker reply');
          equal((await run).type, 'stopped', 'termination settles the active run');
          equal(client.workerGeneration, generation + 1, 'termination replaces Worker');
          assertResult(await client.run('fn main() -> i32 { val values = [40, 2]; values[0] + values[1] }'));
          equal(output(), [], 'terminated output cannot leak into fresh run');
        }
        return { mainTaskTicks: ticks, realWasmDrive: true, stopAndResetRecovery: true, output: [],
          boundary: 'Wrapper signals entry, then calls the original WASM drive with the real infinite program. No synthetic loop or print-based progress oracle; termination does not establish Rust destructor cleanup.' };
      } finally { clearInterval(timer); }
    }
    if (name === 'diagnostics-lossless-results-trap-order') {
      const client = make();
      const diagnostic = await client.run('// 😀\r\nfn main() -> i32 { missing }');
      equal(diagnostic.response.status, 'error', 'compile error');
      const location = diagnostic.response.diagnostics[0].location;
      equal(location.origin, 'memory://main.kgr', 'diagnostic origin');
      equal(location.byte_start, 28, 'UTF-8 span');
      equal(location.start, { offset: 26, line: 1, character: 19 }, 'UTF-16 CRLF position');
      const wide = await client.run('fn main() -> u64 { 18446744073709551615u64 }');
      equal(wide.response.result, { tag: 'u64', value: '18446744073709551615' }, 'lossless integer');
      const trapped = await client.run('use std::io::print; fn base(values: [i32]) -> [i32] { print("base"); values } fn index() -> u64 { print("index"); 18446744073709551615u64 } fn replacement() -> i32 { print("replacement"); 9 } fn main() { val values = [7]; base(values)[index()] = replacement(); print("after"); }');
      equal(trapped.response.status, 'error', 'checked trap');
      equal(output(), ['base', 'index', 'replacement'], 'left-to-right once-only effects before trap');
      assertResult(await client.run('fn main() -> i32 { 42 }'));
      return { location, wide: wide.response.result, trap: trapped.response.error, output: output() };
    }
    if (name === 'cumulative-output-message-and-byte-bounds') {
      const client = make();
      const count = await client.run('use std::io::print; fn main() { var i = 0; while i < 300 { print("x"); i += 1; } }');
      equal(count.response.status, 'complete', 'count workload completes');
      equal(output().length, LIMITS.outputMessages, 'bounded messages after drive returns');
      check(output().every((text) => text === 'x'), 'count output contents');
      equal(count.response.output_truncated, true, 'visible count truncation');
      events.length = 0;
      const half = '😀'.repeat(512);
      const bytes = await client.run(`use std::io::print; fn main() { val half = "${half}"; val text = "{half}{half}😀"; var i = 0; while i < 20 { print(text); i += 1; } }`);
      equal(bytes.response.status, 'complete', 'byte workload completes');
      equal(output().reduce((sum, item) => sum + byteLength(item), 0), LIMITS.outputBytes, 'cumulative UTF-8 bytes');
      equal(output().length, 16, 'byte-limited message count');
      check(output().every((item) => item === '😀'.repeat(1024)), 'UTF-8 codepoints preserved');
      equal(bytes.response.output_truncated, true, 'visible byte truncation');
      events.length = 0;
      await client.run('use std::io::print; fn main() { print("fresh"); }');
      equal(output(), ['fresh'], 'quota resets for next run');
      let rejected = false;
      try { client.run('😀'.repeat(65537)); } catch (error) { rejected = error instanceof RangeError; }
      check(rejected, 'UTF-8 oversize admission');
      return { cumulativeMessages: LIMITS.outputMessages, cumulativeBytes: LIMITS.outputBytes, sourceCap: LIMITS.sourceBytes };
    }
    if (name === 'response-backpressure') {
      let release;
      const gate = new Promise((resolve) => { release = resolve; });
      const client = make({ onEvent: (event) => {
        events.push(event); trace(event);
        if (event.type === 'progress') return gate;
      } });
      const run = client.run('use std::io::print; fn main() { var i = 0; while i < 300 { print("effect"); i += 1; } }');
      await until(() => events.length === 1, 'first response holds credit');
      await delay(350);
      equal(events.length, 1, 'terminal output waits for response credit');
      release();
      const terminal = await run;
      equal(terminal.response.status, 'complete', 'finite execution finishes under backpressure');
      equal(output().length, LIMITS.outputMessages, 'bounded terminal output');
      equal(terminal.response.output_truncated, true, 'flood is visibly truncated');
      equal(events.length, 2, 'one progress and one terminal only');
      assertResult(await client.run('fn main() -> i32 { 42 }'));
      return { heldResponseMilliseconds: 350, responsesBeforeRelease: 1, outputMessages: LIMITS.outputMessages };
    }
    if (name === 'worker-admission-stale-generations') {
      const worker = new Worker('/kagari/wasm/playground/worker.js', { type: 'module' });
      workers.push(worker);
      worker.onmessage = ({ data }) => { events.push(data); trace(data); };
      const message = (type, extra = {}) => ({ version: VERSION, workerGeneration: 7, runGeneration: 11, type, ...extra });
      const run = message('run', { source: 'fn main() -> i32 { 42 }', productURL: new URL('/kagari/wasm/source/kagari_web.js', location.href).href });
      const malformed = [null, {}, { ...run, version: 99 }, { ...run, source: '😀'.repeat(65537) }, { ...run, source: 1 }, message('cancel'), message('reset')];
      for (const item of malformed) worker.postMessage(item);
      worker.postMessage(run);
      await until(() => events.length === 1, 'valid run after malformed traffic');
      equal(events[0].response.status, 'runnable', 'invalid messages did not create a run');
      worker.postMessage({ ...run, runGeneration: 12, source: 'fn main() -> i32 { 99 }' });
      worker.postMessage(message('ack', { workerGeneration: 6, sequence: 1 }));
      worker.postMessage(message('ack', { runGeneration: 10, sequence: 1 }));
      worker.postMessage(message('ack', { sequence: 999 }));
      worker.postMessage(message('wake'));
      await delay(100);
      equal(events.length, 1, 'busy/stale/malformed messages cannot grant credit or flood replies');
      worker.postMessage(message('ack', { sequence: 1 }));
      await until(() => events.length === 2, 'terminal after correct credit');
      assertResult(events[1]);
      worker.postMessage(message('ack', { sequence: 2 }));
      worker.postMessage({ ...run, runGeneration: 12 });
      worker.postMessage(message('ack', { sequence: 2 }));
      await until(() => events.length === 3, 'next generation runnable');
      equal(events[2].runGeneration, 12, 'new run identity');
      worker.postMessage(message('ack', { runGeneration: 12, sequence: 1 }));
      await until(() => events.length === 4, 'next generation complete');
      assertResult(events[3]);
      return { malformedMessages: malformed.length, staleAndBusyDropped: true, nextRun: events[3].response.result };
    }
    if (name === 'client-drops-retired-and-duplicate-replies') {
      const client = make({ workerURL: '/kagari/wasm/fixtures/stale-replies.js' });
      assertResult(await client.run('fn main() -> i32 { 42 }'));
      assertResult(await client.run('fn main() -> i32 { 42 }'));
      client.hardStop();
      assertResult(await client.run('fn main() -> i32 { 42 }'));
      await delay(50);
      const replies = events.filter((event) => event.sequence > 0);
      equal(replies.length, 6, 'exactly one progress/result for each real run');
      equal(replies.map((event) => [event.workerGeneration, event.runGeneration, event.sequence]),
        [[1, 1, 1], [1, 1, 2], [1, 2, 1], [1, 2, 2], [2, 3, 1], [2, 3, 2]], 'only current identities reach consumer');
      return { delivered: replies.length, injectedRetiredOrDuplicate: replies.length * 3, recoveredGeneration: client.workerGeneration };
    }
    if (name === 'waiting-parks-and-reset-replaces') {
      const client = make({ workerURL: '/kagari/wasm/fixtures/waiting.js' });
      const run = client.run('fn main() -> i32 { 42 }');
      await until(() => events.some((event) => event.response?.status === 'waiting'), 'controlled Waiting boundary');
      const parkedCount = events.length;
      await delay(200);
      equal(events.length, parkedCount, 'Waiting does not busy-poll or publish progress');
      equal((await client.reset()).response.status, 'idle', 'reset replaces parked worker');
      equal((await run).type, 'stopped', 'parked run is terminated, not cooperatively cancelled');
      assertResult(await client.run('fn main() -> i32 { 42 }'));
      return { fixture: 'Adapter reports Waiting; repeat polling throws. Real pending-future cancellation is covered natively; no external browser providers installed.', parkedMilliseconds: 200 };
    }
    if (name === 'stop-reset-nonyielding-compile-setup' || name === 'stop-reset-pending-import-setup') {
      const kind = name.includes('compile') ? 'compile-block' : 'import-block';
      for (const action of ['stop', 'reset']) {
        const client = make({ workerURL: `/kagari/wasm/fixtures/${kind}.js` });
        boundaries.length = 0;
        const blocked = client.run('fn main() -> i32 { 42 }');
        await until(() => boundaries.some((item) => item.fixtureBoundary === kind), 'controlled setup boundary');
        if (action === 'stop') client.hardStop();
        else equal((await client.reset()).response.status, 'idle', 'setup reset does not await soft cancellation');
        equal((await blocked).type, 'stopped', 'setup run settles on termination');
        assertResult(await client.run('fn main() -> i32 { 42 }'));
        equal(client.workerGeneration, 2, 'fresh Worker generation');
      }
      return { fixture: `${kind}: setup-only stand-in, not evidence of infinite WASM execution`, stopAndResetRecovery: true };
    }
    if (name === 'fatal-drive-fresh-instance' || name === 'malformed-adapter-fresh-instance') {
      const fixture = name === 'fatal-drive-fresh-instance' ? 'fatal-drive' : 'malformed-response';
      const client = make({ workerURL: `/kagari/wasm/fixtures/${fixture}.js` });
      const fatal = await client.run('fn main() -> i32 { 42 }');
      equal(fatal.type, 'fatal', 'unexpected adapter failure invalidates instance');
      check(fatal.message.includes(fixture === 'fatal-drive' ? 'controlled fatal drive' : 'Invalid adapter'), 'specific fatal evidence');
      assertResult(await client.run('fn main() -> i32 { 42 }'));
      equal(client.workerGeneration, fatal.workerGeneration + 1, 'fatal recovery uses fresh instance');
      return { fixture, fatal: fatal.message, recoveredGeneration: client.workerGeneration, unwindClaim: 'None: controlled JS RuntimeError/invalid response, not Rust panic recovery.' };
    }
    throw new Error(`Unknown case: ${name}`);
  } finally {
    for (const client of clients) client.dispose();
    for (const worker of workers) worker.terminate();
    window.Worker = NativeWorker;
  }
}
