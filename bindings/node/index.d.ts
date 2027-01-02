/// <reference lib="esnext.disposable" />

export type Capability = 'source' | 'jit' | 'stdlib' | 'cancellation'
export function capabilities(): Set<Capability>
export class KagariError extends Error {}
export class Trap extends KagariError { readonly kind: string; readonly code: string }
export class Cancelled extends Trap {}
export class BindError extends KagariError {}
export class BusyError extends KagariError {}
export class UpdateConflict extends KagariError {}
export class Unsupported extends KagariError {}

declare class Resource implements Disposable {
  protected constructor()
  close(): void
  [Symbol.dispose](): void
}
export class Cancel extends Resource {
  constructor()
  readonly cancelled: boolean
  cancel(): void
}
export interface Options { cancel?: Cancel; signal?: AbortSignal }
export interface EngineConfig {
  jit?: 'off' | 'eager' | 'tiered'
  std?: 'none' | 'all'
  requirePatchSupport?: boolean
  overflowChecks?: boolean
  maxStackBytes?: number
  maxHeapBytes?: number
  maxDepth?: number
  maxNodes?: number
  maxStringBytes?: number
}
export class Root extends Resource { private readonly root: never }
export class Struct extends Root { private readonly struct: never }
export class HostObject extends Root { private readonly host: never }
export class CallbackRoot<P extends Params = Params, R extends Descriptor = Descriptor> extends Root {
  readonly signature?: Signature<P, R>
}
interface Arrays {
  i8: Int8Array; i16: Int16Array; i32: Int32Array; i64: BigInt64Array
  u8: Uint8Array; u16: Uint16Array; u32: Uint32Array; u64: BigUint64Array
  f32: Float32Array; f64: Float64Array
}
declare const valueType: unique symbol
export interface Descriptor<K extends string = string, V = unknown> {
  readonly kind: K
  readonly [valueType]: V
}
export type Value<D extends Descriptor> = D[typeof valueType]
export type Params = readonly Descriptor[]
export type Args<P extends Params> = { -readonly [I in keyof P]: Value<P[I]> }
export interface Signature<P extends Params = Params, R extends Descriptor = Descriptor> {
  readonly params: P
  readonly ret: R
}
type Numeric = { readonly [K in keyof Arrays]: Descriptor<K, Arrays[K][number]> }
export const T: Numeric & {
  readonly bool: Descriptor<'bool', boolean>
  readonly unit: Descriptor<'unit', void>
  readonly char: Descriptor<'char', string>
  readonly string: Descriptor<'string', string>
  /** UTF-8 representation of Kagari String; invalid UTF-8 is rejected. */
  readonly bytes: Descriptor<'bytes', Uint8Array>
  readonly struct: Descriptor<'struct', Struct>
  readonly root: Descriptor<'root', Root>
  readonly hostObj: Descriptor<'hostObj', HostObject>
  readonly callback: Descriptor<'callback', CallbackRoot>
  structOf(path: string): Descriptor<'struct', Struct>
  hostType(path: string): Descriptor<'hostObj', HostObject>
  callbackOf<const P extends Params, R extends Descriptor>(sig: Signature<P, R>): Descriptor<'callback', CallbackRoot<P, R>>
}
type Scalar = Numeric[keyof Numeric] | typeof T.bool | typeof T.char | typeof T.string | typeof T.unit | typeof T.bytes
export interface Field<D extends Scalar = Scalar> {
  type: D
  writable?: boolean
  prepare?: (receiver: object, value: Value<D>) => void
}
export class ModuleBuilder extends Resource {
  addFn<const P extends Params, R extends Scalar>(name: string, sig: Signature<P, R>, fn: (...args: Args<P>) => Value<R>): this
  addContextFn<const P extends Params, R extends Scalar>(name: string, sig: Signature<P, R>, fn: (ctx: Context, ...args: Args<P>) => Value<R>): this
  addAsyncFn<const P extends readonly Scalar[], R extends Scalar>(name: string, sig: Signature<P, R>, fn: (...args: [...Args<P>, AbortSignal]) => PromiseLike<Value<R>> | Value<R>): this
  addPendingFn<const P extends readonly Scalar[], R extends Scalar>(name: string, sig: Signature<P, R>, fn: (done: Completer<R>, ...args: Args<P>) => void): this
  addHost<const F extends Record<string, Scalar>>(name: string, fields?: { [K in keyof F]: Field<F[K]> }): this
  addMethod<const P extends Params, R extends Scalar, O extends object>(owner: string, name: string, sig: Signature<P, R>, fn: (receiver: O, ...args: Args<P>) => Value<R>, options?: { unique?: boolean }): this
}
export class EngineBuilder {
  constructor(options?: EngineConfig)
  addModule(path: string, configure: (module: ModuleBuilder) => void): this
  build(options?: Options): Engine
}
export class Engine extends Resource {
  loadBytes(data: Uint8Array, options?: Options): Program
  loadPackage(data: Uint8Array, companions: Iterable<Uint8Array>, options?: Options): Program
  compileSource(source: string, options?: Options): Program
  compileFile(path: string, options?: Options): Program
  exportBytes(source: string, options?: Options): Uint8Array
  exportDeclarations(dir: string): void
}
export class ModuleIdentity {
  constructor(packageId: string, segments?: Iterable<string>)
  readonly packageId: string
  readonly segments: readonly string[]
}
export class PreparedUpdate extends Resource { private readonly draft: never }
export class HostType extends Resource { private readonly type: never }
export class Registration extends Resource { private readonly registration: never }
export class Func<P extends Params = Params, R extends Descriptor = Descriptor, A extends boolean = boolean> extends Resource {
  readonly params: P
  readonly ret: R
  readonly isAsync: A
}
export class Program extends Resource {
  readonly patchPredecessor: Uint8Array | null
  preparePatch(data: Uint8Array, owners: Iterable<ModuleIdentity>, options?: Options): PreparedUpdate
  publish(draft: PreparedUpdate, options?: Options): void
  reloadSource(source: string, options?: Options): void
  createRuntime<D = unknown>(options?: { data?: D; fixed?: boolean }): Runtime<D>
  hostType(path: string): HostType
  bind<const P extends Params = Params, R extends Descriptor = Descriptor>(path: string, sig?: Signature<P, R>): Func<P, R, false>
  tryBind<const P extends Params = Params, R extends Descriptor = Descriptor>(path: string, sig?: Signature<P, R>): Func<P, R, false> | null
  bindAsync<const P extends Params = Params, R extends Descriptor = Descriptor>(path: string, sig?: Signature<P, R>): Func<P, R, true>
  tryBindAsync<const P extends Params = Params, R extends Descriptor = Descriptor>(path: string, sig?: Signature<P, R>): Func<P, R, true> | null
}
export class Context {
  private constructor()
  readonly data: unknown
  checkCancel(): void
  callCallback<P extends Params, R extends Descriptor>(root: CallbackRoot<P, R>, values: NoInfer<Args<P>>, signature?: Signature<P, R>): Value<R>
}
export type CompletionOutcome = 'Accepted' | 'AlreadyCompleted' | 'Retired'
export class Completer<R extends Descriptor = Descriptor> extends Resource {
  readonly signal: AbortSignal
  readonly cancelled: boolean
  resolve(value: Value<R>): CompletionOutcome
  reject(reason: unknown): CompletionOutcome
  cancel(): CompletionOutcome
}
export const DriveStatus: { readonly Idle: 'Idle'; readonly Runnable: 'Runnable'; readonly Waiting: 'Waiting' }
export type DriveStatus = keyof typeof DriveStatus
export class Task<V = unknown> extends Resource {
  poll(): boolean
  takeResult(): V
  cancel(): void
}
export interface EntryValue { value: unknown; isErr: boolean }
type Inputs<P extends Params> = [] extends P ? [values?: Args<P>, options?: Options] : [values: Args<P>, options?: Options]
export class Runtime<D = unknown> extends Resource {
  data: D
  collect(): void
  runEntry(options?: Options): EntryValue
  call<P extends Params, R extends Descriptor>(func: Func<P, R, false>, ...args: NoInfer<Inputs<P>>): Value<R>
  callOffThread<P extends Params, R extends Descriptor>(func: Func<P, R, false>, ...args: NoInfer<Inputs<P>>): Promise<Value<R>>
  getField<V extends Descriptor = Descriptor>(root: Struct, name: string, type?: V, options?: Options): Value<V>
  setField<V extends Scalar>(root: Struct, name: string, type: V, value: NoInfer<Value<V>>, options?: Options): void
  arrayCopy<K extends keyof Arrays>(root: Root, type: Numeric[K] & { kind: K }): Arrays[K]
  arrayWrite<K extends keyof Arrays>(root: Root, type: Numeric[K] & { kind: K }, array: NoInfer<Arrays[K]>): void
  registerHost(type: HostType, receiver: object): Registration
  rootHost(registration: Registration): HostObject
  removeHost(registration: Registration): void
  callScoped<const P extends Params, R extends Descriptor>(func: Func<readonly [typeof T.hostObj, ...P], R, false>, type: HostType, receiver: object, ...args: NoInfer<Inputs<P>>): Value<R>
  callCallback<P extends Params, R extends Descriptor>(root: CallbackRoot<P, R>, values: NoInfer<Args<P>>, options?: Options & { signature?: Signature<P, R> }): Value<R>
  submit<P extends Params, R extends Descriptor>(func: Func<P, R, true>, ...args: NoInfer<Inputs<P>>): Task<Value<R>>
  driveReady(): DriveStatus
  setWaker(wake: () => void): void
  callAsync<P extends Params, R extends Descriptor>(func: Func<P, R, true>, ...args: NoInfer<Inputs<P>>): Promise<Value<R>>
}
