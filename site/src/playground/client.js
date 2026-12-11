import { LIMITS, VERSION, byteLength, emptyResponse, validEvent, validateSource } from './protocol.js';

/** Browser execution client (no DOM/rendering):
 * new PlaygroundClient({ onEvent, workerURL, productURL }).
 * URLs are trusted application assets, never editor/script input. Defaults put
 * worker.js beside this module and source/kagari_web.js beside playground/.
 * Construction is lazy: no Worker or WASM download until run/reset/hardStop.
 *
 * run(source) synchronously rejects invalid/busy/disposed admission, otherwise
 * returns Promise<terminal event>. There is no queued run. Runtime/compile errors
 * resolve as result events, not rejected promises. Tagged i64/u64 strings and
 * diagnostic UTF-16 positions pass through unchanged. Render all text as text.
 *
 * onEvent(event) receives progress/result/reset/fatal/stopped/disposed. It may
 * return a Promise: the next worker response waits for it, NOT execution/cleanup.
 * Do not await the active run inside onEvent (that would hold its response ACK).
 * Stop/Reset do not wait for observers; avoid recursively issuing lifecycle calls.
 * A throwing/rejecting observer retires the Worker and settles the run as fatal.
 * Progress/output are deltas; output_truncated is sticky for the entire run.
 * The terminal event contains only the remaining output, not a repeated transcript.
 *
 * reset(): Promise<event>, immediately terminates/replaces the Worker, settles an
 *   active run as stopped and reports local idle. Never waits for Worker cleanup.
 * hardStop(): event, immediately terminates/replaces Worker and settles outstanding
 *   operations as stopped. Neither operation promises destructors or rollback.
 * Output is visible only after drive returns; termination discards unsent output.
 * dispose(): event, idempotent hard termination with no replacement; final.
 * Fatal faults terminate before notifying; the next run lazily uses a fresh Worker.
 * Read-only busy/disposed/workerGeneration/runGeneration support UI state and
 * deferred-render guards. Each event identifies those generations; local lifecycle events
 * have sequence 0. An in-progress old observer cannot be recalled; UI code that
 * defers rendering itself must compare generations before committing that work.
 */
export class PlaygroundClient {
  #onEvent;
  #workerURL;
  #productURL;
  #worker;
  #generation = 1;
  #runGeneration = 0;
  #active;
  #disposed = false;
  #disposedEvent;

  constructor({ onEvent = () => {},
    workerURL = new URL('./worker.js', import.meta.url),
    productURL = new URL('../source/kagari_web.js', import.meta.url) } = {}) {
    if (typeof onEvent !== 'function') throw new TypeError('onEvent must be a function');
    this.#onEvent = onEvent;
    this.#workerURL = new URL(workerURL, import.meta.url);
    this.#productURL = new URL(productURL, import.meta.url).href;
    if (this.#productURL.length > LIMITS.urlBytes || byteLength(this.#productURL) > LIMITS.urlBytes) throw new RangeError('productURL exceeds protocol limit');
  }

  get workerGeneration() { return this.#generation; }
  get runGeneration() { return this.#runGeneration; }
  get busy() { return Boolean(this.#active); }
  get disposed() { return this.#disposed; }

  #assertLive() {
    if (this.#disposed) throw new Error('PlaygroundClient is disposed');
  }

  #ensureWorker() {
    if (this.#worker) return;
    const worker = new Worker(this.#workerURL, { type: 'module', name: 'kagari-playground' });
    this.#worker = worker;
    const generation = this.#generation;
    worker.addEventListener('message', ({ data }) => {
      if (worker === this.#worker && generation === this.#generation) void this.#receive(data);
    });
    worker.addEventListener('error', (event) => {
      event.preventDefault();
      if (worker === this.#worker) this.#retire('fatal', 'Worker initialization or execution failed');
    });
    worker.addEventListener('messageerror', () => {
      if (worker === this.#worker) this.#retire('fatal', 'Worker response could not be decoded');
    });
  }

  #post(type, extra = {}) {
    this.#worker.postMessage({ version: VERSION, type, workerGeneration: this.#generation,
      runGeneration: this.#active.id, ...extra });
  }

  #begin(extra) {
    const id = ++this.#runGeneration;
    if (!Number.isSafeInteger(id)) throw new Error('Run generation exhausted; create a new client');
    let resolve;
    const promise = new Promise((accept) => { resolve = accept; });
    this.#active = { id, resolve, sequence: 0, receiving: false, bytes: 0, messages: 0, truncated: false };
    try { this.#ensureWorker(); this.#post('run', extra); }
    catch (error) { this.#retire('fatal', String(error.message ?? error).slice(0, 1000)); }
    return promise;
  }

  run(source) {
    this.#assertLive();
    if (this.busy) throw new Error('PlaygroundClient is busy; no run queue is installed');
    validateSource(source);
    return this.#begin({ source, productURL: this.#productURL });
  }

  reset() {
    this.#assertLive();
    const retired = this.#retire('stopped', 'Worker terminated for reset; unsent output discarded', false);
    try { this.#ensureWorker(); }
    catch (error) { return Promise.resolve(this.#retire('fatal', String(error.message ?? error).slice(0, 1000))); }
    const event = { ...retired, type: 'reset', response: emptyResponse('idle') };
    this.#notify(event);
    return Promise.resolve(event);
  }

  async #receive(event) {
    const active = this.#active;
    // Old workers/runs/sequences are ignored, including queued observer continuations.
    if (!active || event?.workerGeneration !== this.#generation || event?.runGeneration !== active.id) return;
    if (Number.isSafeInteger(event.sequence) && event.sequence > 0 && event.sequence <= active.sequence) return;
    if (!validEvent(event)) { this.#retire('fatal', 'Malformed Worker response'); return; }
    if (event.type === 'fatal') { this.#retire('fatal', event.message); return; }
    if (active.receiving || event.sequence !== active.sequence + 1) {
      this.#retire('fatal', 'Worker violated response credit/sequence');
      return;
    }
    active.bytes += event.response.output.reduce((sum, item) => sum + byteLength(item), 0);
    active.messages += event.response.output.length;
    if (active.bytes > LIMITS.outputBytes || active.messages > LIMITS.outputMessages
        || (active.truncated && !event.response.output_truncated)) {
      this.#retire('fatal', 'Worker violated cumulative output limits');
      return;
    }
    active.truncated ||= event.response.output_truncated;
    active.sequence = event.sequence;
    active.receiving = true;
    const { type, sequence, workerGeneration } = event;
    try {
      await this.#onEvent(event);
      if (this.#active !== active || workerGeneration !== this.#generation) return;
      // ACK before resolving/calling a new run: FIFO clears the worker's old owner.
      this.#post('ack', { sequence });
      active.receiving = false;
      if (type !== 'progress') { this.#active = undefined; active.resolve(event); }
    } catch (error) {
      if (this.#active === active) this.#retire('fatal', `Event delivery failed: ${String(error.message ?? error).slice(0, 900)}`, false);
    }
  }

  #retire(type, message, notify = true) {
    const event = { version: VERSION, type, workerGeneration: this.#generation,
      runGeneration: this.#active?.id ?? this.#runGeneration, sequence: 0, message };
    this.#worker?.terminate();
    this.#worker = undefined;
    this.#generation += 1;
    const active = this.#active;
    this.#active = undefined;
    active?.resolve(event);
    // Lifecycle notifications do not hold an ACK. A broken observer cannot prevent
    // termination or create an unhandled rejection by also rejecting this notice.
    if (notify) this.#notify(event);
    return event;
  }

  #notify(event) {
    try { Promise.resolve(this.#onEvent(event)).catch(() => {}); } catch { /* Already retired. */ }
  }

  hardStop() {
    this.#assertLive();
    const event = this.#retire('stopped', 'Worker terminated; unsent output discarded, completed effects not rolled back');
    try { this.#ensureWorker(); }
    catch (error) { this.#retire('fatal', String(error.message ?? error).slice(0, 1000)); }
    return event;
  }

  dispose() {
    if (this.#disposed) return this.#disposedEvent;
    this.#disposed = true;
    this.#disposedEvent = this.#retire('disposed', 'Client disposed');
    return this.#disposedEvent;
  }
}
