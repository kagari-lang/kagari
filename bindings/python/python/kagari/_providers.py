import asyncio
from contextvars import ContextVar
import inspect
from typing import get_type_hints

from . import _native as n
from ._types import (ActorData, Context, descriptor, normalize, pack_one, unpack)


_driving_loop = ContextVar('kagari_loop', default=None)


def fn(f):
    f._kagari = 'sync'
    return f


def async_fn(f):
    f._kagari = 'async'
    return f


def pending_fn(f):
    f._kagari = 'pending'
    return f


def method(f=None, *, unique=False):
    def register(func):
        func._kagari_method = unique
        return func
    return register if f is None else register(f)


class Field:
    def __init__(self, ty, default, *, writable=True, prepare=None):
        self.ty = normalize(ty)
        self.default = default
        self.writable = writable
        self.validate = prepare

    def __set_name__(self, cls, name):
        self.key = '_kagari_' + name

    def slot(self, receiver):
        values = vars(receiver)
        if self.key not in values:
            values[self.key] = n.Cell(descriptor(self.ty), pack_one(self.ty, self.default))
        return values[self.key]

    def prepare(self, receiver, value):
        if self.validate is not None:
            self.validate(receiver, value)
        return self.slot(receiver)

    def __get__(self, receiver, cls=None):
        if receiver is None:
            return self
        return self.slot(receiver).get()

    def __set__(self, receiver, value):
        self.slot(receiver).set(pack_one(self.ty, value))


class Completer:
    def __init__(self, raw, result):
        self._raw = raw
        self._result = result

    @property
    def cancelled(self):
        return self._raw.cancelled

    def resolve(self, value):
        return self._raw.resolve(pack_one(self._result, value))

    def reject(self, message):
        return self._raw.reject(message)

    def cancel(self):
        return self._raw.cancel()


def _schedule(done, f, args):
    loop = _driving_loop.get() or asyncio.get_running_loop()

    async def run():
        task = asyncio.current_task()
        # Retain the subscription only for the lifetime of this producer.
        subscription = done._raw.on_cancel(lambda: loop.call_soon_threadsafe(task.cancel))
        try:
            if not done.cancelled:
                done.resolve(await f(*args))
        except asyncio.CancelledError:
            done.cancel()
        except BaseException as error:
            done.reject(f'{type(error).__name__}: {error}')
        finally:
            del subscription

    def spawn():
        if not done.cancelled:
            loop.create_task(run())

    loop.call_soon_threadsafe(spawn)


def _signature(f, *, receiver=False):
    hints = get_type_hints(f, include_extras=True)
    params = list(inspect.signature(f).parameters.values())[int(receiver):]
    if any(p.kind not in (p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD) for p in params):
        raise TypeError('Kagari providers require positional parameters')
    try:
        return [hints[p.name] for p in params], normalize(hints['return'])
    except KeyError as exc:
        raise TypeError(f'missing annotation: {exc}') from None


def _function(module, name, f, kind):
    params, ret = _signature(f)
    if inspect.iscoroutinefunction(f) != (kind == 'async'):
        raise TypeError('use async_fn for coroutine functions only')
    inject = None
    if params and params[0] in (ActorData, Context, Completer):
        inject = params.pop(0)
    if (kind == 'pending') != (inject is Completer) or (kind == 'async' and inject):
        raise TypeError('pending_fn requires a leading Completer; async_fn takes only values')
    types = tuple(map(normalize, params))

    def invoke(raw, values):
        args = [unpack(t, v) for t, v in zip(types, values, strict=True)]
        if kind == 'async':
            return _schedule(Completer(raw, ret), f, args)
        if kind == 'pending':
            f(Completer(raw, ret), *args)
            return
        if inject is not None:
            args.insert(0, raw.data if inject is ActorData else Context(raw))
        return pack_one(ret, f(*args))

    module.function(name, [descriptor(t) for t in types], descriptor(ret), invoke, kind != 'sync')


def _method(module, owner, name, f):
    params, ret = _signature(f, receiver=True)
    if inspect.iscoroutinefunction(f):
        raise TypeError('Host methods are synchronous')

    def invoke(obj, values):
        return pack_one(ret, f(obj, *values))

    module.method(owner, name, [descriptor(t) for t in params], descriptor(ret),
                  invoke, f._kagari_method)


class EngineBuilder:
    def __init__(self, *, jit='off', std='none', require_patch_support=False,
                 overflow_checks=True, max_stack_bytes=None, max_heap_bytes=None,
                 max_depth=None, max_nodes=None, max_string_bytes=None):
        if std not in ('all', 'none'):
            raise ValueError('expected std="all" or "none"')
        self._options = (jit, std == 'all', require_patch_support, overflow_checks)
        self._limits = (max_stack_bytes, max_heap_bytes, max_depth, max_nodes, max_string_bytes)
        self._modules = {}
        self._hosts = {}

    def _module(self, path):
        if self._modules is None:
            raise RuntimeError('builder consumed')
        if path not in self._modules:
            self._modules[path] = n.Module(path)
        return self._modules[path]

    def module(self, path):
        def decorate(cls):
            self.add_module(path, cls())
            return cls
        return decorate

    def add_module(self, path, provider):
        module = self._module(path)
        for name, member in vars(type(provider)).items():
            if hasattr(member, '_kagari'):
                _function(module, name, getattr(provider, name), member._kagari)

    def host(self, path):
        def decorate(cls):
            namespace, sep, name = path.rpartition('::')
            if not sep:
                raise ValueError('expected a qualified Host type')
            module = self._module(namespace)
            module.host(name, [(key, descriptor(field.ty), field.slot,
                                field.prepare if field.writable else None)
                               for key, field in vars(cls).items() if isinstance(field, Field)])
            for key, member in vars(cls).items():
                if hasattr(member, '_kagari_method'):
                    _method(module, name, key, member)
            self._hosts[path] = cls
            return cls
        return decorate

    def build(self, *, cancel=None):
        from ._api import Engine
        builder = n.Builder()
        if self._modules is None:
            raise RuntimeError('builder consumed')
        modules, self._modules = self._modules, None
        for module in modules.values():
            builder.add(module)
        return Engine(builder.build(self._options, self._limits, cancel), self._hosts)
