from dataclasses import dataclass, fields, is_dataclass
from typing import Annotated, get_args, get_origin, get_type_hints

from . import _native as n


class I8(int): pass
class I16(int): pass
class I32(int): pass
class I64(int): pass
class U8(int): pass
class U16(int): pass
class U32(int): pass
class U64(int): pass
class F32(float): pass
class F64(float): pass
class Char(str): pass


Unit = type(None)
Bool = bool
Str = str


@dataclass(frozen=True)
class ModuleIdentity:
    package_id: str
    segments: tuple[str, ...] = ()


@dataclass(frozen=True)
class EntryValue:
    value: object
    is_err: bool


class Root:
    def __init__(self, lease):
        self._lease = lease


class Struct(Root):
    def snapshot(self, actor, schema):
        if not is_dataclass(schema):
            raise TypeError('expected a dataclass schema')
        hints = get_type_hints(schema, include_extras=True)
        return schema(**{f.name: actor.get_field(self, f.name, hints[f.name])
                         for f in fields(schema) if f.init})


class Host(Root): pass


@dataclass(frozen=True)
class _CallbackSpec:
    params: tuple
    ret: object


class Callback(Root):
    def __class_getitem__(cls, spec):
        params, ret = spec
        return _CallbackSpec(tuple(params), ret)

    def __init__(self, lease, spec):
        super().__init__(lease)
        self._spec = spec

    def _arguments(self, values):
        if self._spec is Callback:
            return [descriptor(type(v)) for v in values], values
        return [descriptor(t) for t in self._spec.params], pack(self._spec.params, values)

    def _result(self, value):
        return value if self._spec is Callback else unpack(self._spec.ret, value)


class Context:
    def __init__(self, raw):
        self._raw = raw

    @property
    def data(self):
        return self._raw.data

    def call_callback(self, callback, *values):
        return callback._result(self._raw.callback(callback._lease, *callback._arguments(values)))

    def check_cancel(self):
        self._raw.check_cancel()


class ActorData:
    """Injection marker for the first parameter of a synchronous provider."""


class HostType:
    def __init__(self, raw, cls):
        self._raw = raw
        self.cls = cls

    def check(self, obj):
        if not isinstance(obj, self.cls):
            raise TypeError(f'expected {self.cls.__name__}')
        return obj


NUMBERS = (I8, I16, I32, I64, U8, U16, U32, U64, F32, F64)
TYPES = {t.__name__: t for t in (*NUMBERS, Char, Root, Struct, Host, Callback)}
TYPES.update(Unit=Unit, Bool=Bool, Str=Str)
_NAMES = {t: name for name, t in TYPES.items()}


def normalize(t):
    if t is None:
        return Unit
    if get_origin(t) is Annotated:
        base, *markers = get_args(t)
        if len(markers) == 1 and markers[0] in NUMBERS and base is markers[0].__base__:
            return markers[0]
        raise TypeError('expected a single matching numeric width')
    if t not in _NAMES and t is not bytes and not isinstance(t, _CallbackSpec):
        raise TypeError(f'expected explicit Kagari type, got {t!r}')
    return t


def descriptor(t):
    t = normalize(t)
    if isinstance(t, _CallbackSpec):
        return n.Descriptor.callback([descriptor(a) for a in t.params], descriptor(t.ret))
    return n.Descriptor('Str' if t is bytes else _NAMES[t])


def pack_one(t, value):
    t = normalize(t)
    if isinstance(value, Root):
        return value._lease
    if t is bytes:
        if not isinstance(value, bytes):
            raise TypeError('expected UTF-8 bytes')
        return value.decode()
    if type(value) in (*NUMBERS, Char) and type(value) is not t:
        raise TypeError(f'expected {t}, got {type(value)}')
    return value


def pack(types, values):
    if len(types) != len(values):
        raise TypeError(f'expected {len(types)} arguments, got {len(values)}')
    return tuple(pack_one(t, v) for t, v in zip(types, values))


def unpack(t, value):
    if isinstance(value, n.Lease):
        cls = TYPES[value.kind]
        if cls is Callback:
            return Callback(value, t if isinstance(t, _CallbackSpec) else Callback)
        return cls(value)
    if t is bytes:
        return value.encode()
    return value
