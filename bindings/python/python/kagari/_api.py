import asyncio
from array import array
from contextlib import contextmanager
from enum import StrEnum
from threading import Timer

from . import _native as n
from ._providers import _driving_loop
from ._types import (Callback, EntryValue, Host, HostType, Root, Struct, TYPES,
                     descriptor, normalize, pack, pack_one, unpack)


class DriveStatus(StrEnum):
    Idle = 'Idle'
    Runnable = 'Runnable'
    Waiting = 'Waiting'


def capabilities():
    return frozenset(name for name, enabled in zip(
        ('source', 'jit', 'stdlib', 'cancellation'), n.features, strict=True) if enabled)


def _source():
    if 'source' not in capabilities():
        raise n.Unsupported('source disabled')


@contextmanager
def _deadline(cancel, timeout_ms):
    if timeout_ms is None:
        yield cancel
        return
    if 'cancellation' not in capabilities():
        raise n.Unsupported('execution cancellation disabled')
    if timeout_ms < 0 or cancel is not None:
        raise ValueError('provide a nonnegative timeout or a cancellation token, not both')
    token = n.Cancel()
    timer = Timer(timeout_ms / 1000, token.cancel)
    if timeout_ms:
        timer.start()
    else:
        token.cancel()
    try:
        yield token
    finally:
        timer.cancel()


class Engine:
    def __init__(self, raw, hosts):
        self._raw = raw
        self._hosts = hosts

    def load_bytes(self, data, *, cancel=None):
        return self.load_package(data, (), cancel=cancel)

    def load_package(self, data, companions, *, cancel=None):
        return Program(self._raw.load(data, tuple(companions), cancel), self._hosts)

    def compile_source(self, source, *, cancel=None):
        _source()
        return Program(self._raw.compile_source(source, cancel), self._hosts)

    def compile_file(self, path, *, cancel=None):
        _source()
        return Program(self._raw.compile_file(path, cancel), self._hosts)

    def export_declarations(self, directory):
        _source()
        self._raw.export_declarations(directory)

    def export_bytes(self, source, *, cancel=None):
        _source()
        return bytes(self._raw.export_bytes(source, cancel))


class Func:
    def __init__(self, raw, params, ret):
        self._raw = raw
        self.params = params
        self.ret = ret
        self.is_async = raw.is_async


_UNSET = object()


class Program:
    def __init__(self, raw, hosts):
        self._raw = raw
        self._hosts = hosts

    @property
    def patch_predecessor(self):
        result = self._raw.predecessor()
        return None if result is None else bytes(result)

    def prepare_patch(self, data, owners, *, cancel=None):
        return self._raw.prepare(data, [(o.package_id, o.segments) for o in owners], cancel)

    def publish(self, draft, *, cancel=None):
        self._raw.publish(draft, cancel)

    def reload_source(self, source, *, cancel=None):
        _source()
        self._raw.reload_source(source, cancel)

    def create_runtime(self, *, fixed=False, data=None):
        return Runtime(self._raw.actor(fixed, data))

    def host_type(self, path):
        return HostType(self._raw.host_type(path), self._hosts[path])

    def _lookup(self, path, params, ret, asynchronous, optional):
        func = self._raw.lookup(path, asynchronous, optional)
        if func is None:
            return None
        inferred = tuple(TYPES[t] for t in func.params)
        result = TYPES[func.result]
        if params is None and ret is _UNSET:
            return Func(func, inferred, result)
        if params is None or ret is _UNSET:
            raise TypeError('provide both params and ret')
        params = tuple(normalize(t) if not isinstance(t, str) else t for t in params)
        ret = normalize(ret) if not isinstance(ret, str) else ret

        def check(t, actual):
            if isinstance(t, str):
                return self._raw.struct_type(t)
            if t in (Root, Struct, Host, Callback):
                if t is not actual and not (t is Root and issubclass(actual, Root)):
                    raise n.BindError('root signature mismatch')
                return None
            return descriptor(t)

        if len(params) != len(inferred):
            raise n.BindError('parameter count mismatch')
        func.check([check(t, a) for t, a in zip(params, inferred)], check(ret, result))
        return Func(func, tuple(Struct if isinstance(t, str) else t for t in params),
                    Struct if isinstance(ret, str) else ret)

    def bind(self, path, *, params=None, ret=_UNSET):
        return self._lookup(path, params, ret, False, False)

    def try_bind(self, path, *, params=None, ret=_UNSET):
        return self._lookup(path, params, ret, False, True)

    def bind_async(self, path, *, params=None, ret=_UNSET):
        return self._lookup(path, params, ret, True, False)

    def try_bind_async(self, path, *, params=None, ret=_UNSET):
        return self._lookup(path, params, ret, True, True)


class Task:
    def __init__(self, raw, actor, ret):
        self._raw = raw
        self._actor = actor
        self._ret = ret

    def poll(self):
        return self._raw.poll()

    def cancel(self):
        self._raw.cancel()

    def take_result(self):
        return unpack(self._ret, self._actor.take(self._raw))


class Runtime:
    def __init__(self, raw):
        self._raw = raw
        self._waiting = {}
        self._pump = None
        self._loop = None

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def close(self):
        self._raw.close()
        if self._pump is not None:
            self._loop.call_soon_threadsafe(self._wake.set)

    @property
    def data(self):
        return self._raw.data()

    @data.setter
    def data(self, data):
        self._raw.set_data(data)

    def collect(self):
        self._raw.collect()

    def call(self, func, *args, cancel=None, timeout_ms=None):
        with _deadline(cancel, timeout_ms) as token:
            value = self._raw.call(func._raw, pack(func.params, args), token)
        return unpack(func.ret, value)

    def run_entry(self, *, cancel=None):
        value, err = self._raw.entry(cancel)
        return EntryValue(unpack(None, value), err)

    def get_field(self, obj, name, ty=None, *, cancel=None):
        kind, value = self._raw.field(obj._lease, name, cancel)
        if ty is not None:
            ty = normalize(ty)
            if (TYPES[kind] is not ty and not (ty is bytes and kind == 'Str')
                    and not (ty is Root and isinstance(value, n.Lease))):
                raise TypeError(f'field {name} has type {kind}, expected {ty}')
        return unpack(ty, value)

    def set_field(self, obj, name, ty, value, *, cancel=None):
        self._raw.set_field(obj._lease, name, descriptor(ty), pack_one(ty, value), cancel)

    def register_host(self, ty, obj):
        return self._raw.register(ty._raw, ty.check(obj))

    def root_host(self, registration):
        return Host(self._raw.root(registration))

    def remove_host(self, registration):
        self._raw.remove(registration)

    def call_scoped(self, func, ty, obj, *args, cancel=None):
        value = self._raw.scoped(func._raw, ty._raw, ty.check(obj), pack(func.params[1:], args), cancel)
        return unpack(func.ret, value)

    def call_callback(self, callback, *values, cancel=None):
        result = self._raw.callback(callback._lease, *callback._arguments(values), cancel)
        return callback._result(result)

    def array_view(self, root, ty, *, writable=False):
        return memoryview(self._raw.export(root._lease, descriptor(ty), writable))

    def array_copy(self, root, ty):
        with self.array_view(root, ty) as view:
            copied = array(view.format)
            copied.frombytes(view.tobytes())
            return copied

    def submit(self, func, *args, cancel=None):
        raw = self._raw.submit(func._raw, pack(func.params, args), cancel)
        return Task(raw, self._raw, func.ret)

    def drive_ready(self):
        return DriveStatus(self._raw.drive())

    def set_waker(self, callback):
        self._raw.arm(callback)

    async def _drive(self):
        loop, wake = self._loop, self._wake
        token = _driving_loop.set(loop)
        try:
            while self._waiting:
                wake.clear()
                async with self._lock:
                    state = await asyncio.to_thread(self.drive_ready)
                    for task in tuple(self._waiting):
                        if task.poll():
                            future = self._waiting.pop(task)
                            try:
                                future.set_result(task.take_result())
                            except BaseException as error:
                                future.set_exception(error)
                    if not self._waiting:
                        return
                    if state == DriveStatus.Waiting:
                        self.set_waker(lambda: loop.call_soon_threadsafe(wake.set))
                    elif state == DriveStatus.Idle:
                        raise RuntimeError('idle actor with pending tasks')
                if state == DriveStatus.Waiting:
                    await wake.wait()
                else:
                    await asyncio.sleep(0)
        except BaseException as error:
            for task, future in self._waiting.items():
                task.cancel()
                future.set_exception(error)
            self._waiting.clear()
        finally:
            _driving_loop.reset(token)
            self._pump = None

    async def call_async(self, func, *args, cancel=None, timeout_ms=None):
        loop = asyncio.get_running_loop()
        if loop is not self._loop:
            if self._pump is not None:
                raise n.BusyError('actor already driven by another event loop')
            self._loop, self._wake, self._lock = loop, asyncio.Event(), asyncio.Lock()
        async with asyncio.timeout(None if timeout_ms is None else timeout_ms / 1000):
            async with self._lock:
                task = self.submit(func, *args, cancel=cancel)
                future = self._waiting[task] = loop.create_future()
                if self._pump is None:
                    self._pump = loop.create_task(self._drive())
                self._wake.set()
            try:
                return await asyncio.shield(future)
            except asyncio.CancelledError:
                task.cancel()
                self._wake.set()
                try:
                    await asyncio.shield(future)
                except Exception:
                    pass  # Cancellation owns the Python outcome; still drain the SDK task.
                raise
