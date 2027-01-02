from dataclasses import dataclass
import threading
from typing import Annotated

import pytest
import kagari as k

from conftest import ARTIFACTS, FULL, SOURCES, artifact, source


def test_capabilities_and_load(engine):
    if FULL:
        assert k.capabilities() == {'jit', 'source', 'stdlib', 'cancellation'}
        jit = k.EngineBuilder(jit='eager', std='all').build()
        p = jit.compile_file(SOURCES / 'v1.kgr')
        assert p.create_runtime().call(p.bind('version')) == 1
    else:
        assert not k.capabilities()
        for opts in ({'jit': 'eager'}, {'std': 'all'}):
            with pytest.raises(k.Unsupported):
                k.EngineBuilder(**opts).build()
        with pytest.raises(k.Unsupported):
            engine.compile_source(source('v1'))
    for p in (engine.load_bytes(artifact('graph.kapp')),
              engine.load_package(artifact('graph-0.kbc'),
                                  [artifact(f'graph-{i}.kbc') for i in (1, 2, 3)])):
        assert p.create_runtime().run_entry() == k.EntryValue(42, False)
    with pytest.raises(k.KagariError):
        engine.load_package(artifact('graph-0.kbc'), [])
    with pytest.raises(k.KagariError):
        engine.load_bytes(b'bad')
    cancel = k.Cancel()
    cancel.cancel()
    assert cancel.cancelled
    with pytest.raises(k.Cancelled):
        engine.load_bytes(artifact('values.kbc'), cancel=cancel)


def test_entry_err_is_not_a_trap(engine):
    with engine.load_bytes(artifact('entry.kbc')).create_runtime() as a:
        assert a.run_entry() == k.EntryValue(42, False)
        assert a.run_entry() == k.EntryValue('rejected', True)
        with pytest.raises(k.Trap, match='ScriptTrap') as exc:
            a.run_entry()
        assert exc.value.kind == 'ScriptTrap' and exc.value.code
    with pytest.raises(RuntimeError, match='closed'):
        a.run_entry()


@pytest.mark.parametrize('t', [k.I8, k.I16, k.I32, k.I64, k.U8, k.U16, k.U32, k.U64])
def test_widths(values, t):
    bits = int(t.__name__[1:])
    signed = t.__name__[0] == 'I'
    lo, hi = -(1 << (bits-1)) if signed else 0, (1 << (bits-signed)) - 1
    func = values.bind('echo_' + t.__name__.lower(), params=(t,), ret=t)
    assert (func.params, func.ret) == ((t,), t)
    a = values.create_runtime()
    for v in (lo, t(hi)):
        assert a.call(func, v) == v
    for v in (lo - 1, hi + 1):
        with pytest.raises(OverflowError):
            a.call(func, v)
    for v in (True, 1.0, k.U16(1) if t is k.I32 else k.I32(1)):
        with pytest.raises(TypeError):
            a.call(func, v)


def test_scalars_and_binding(values):
    a = values.create_runtime()
    for name, t, value in [('unit', k.Unit, None), ('bool', k.Bool, False), ('char', k.Char, '🦀'),
                           ('f32', k.F32, 1.25), ('f64', k.F64, -1.125), ('string', k.Str, '猫\0🐈')]:
        assert a.call(values.bind('echo_' + name, params=(t,), ret=t), value) == value
    assert a.call(values.bind('echo_string', params=(bytes,), ret=bytes), b'a\0b') == b'a\0b'
    assert values.try_bind('absent') is None
    assert values.try_bind_async('absent') is None
    with pytest.raises(k.BindError):
        values.try_bind_async('echo_i32')
    with pytest.raises(k.BindError):
        values.try_bind('echo_i32', params=(k.I64,), ret=k.I32)
    with pytest.raises(k.BindError):
        values.bind('player', params=(), ret='Team')
    for name, v in [('char', 'ab'), ('bool', 1), ('unit', 0), ('char', '\ud800'), ('f32', 1e300)]:
        with pytest.raises((ValueError, TypeError, OverflowError)):
            a.call(values.bind('echo_' + name), v)


def test_leases_fields_and_schema(values):
    a, peer = values.create_runtime(), values.create_runtime(fixed=True)
    player = a.call(values.bind('player', params=(), ret='Player'))
    pair = values.bind('f', params=(k.Struct, k.Root), ret=k.I32)
    assert a.call(pair, player, player) == 41
    a.collect()
    a.set_field(player, 'score', k.I32, 50)
    assert a.get_field(player, 'score') == 50
    with pytest.raises(k.Trap, match='StaleHandle'):
        peer.call(pair, player, player)
    with pytest.raises(k.Trap, match='ArgumentTypeMismatch'):
        a.call(pair, player, a.call(values.bind('team')))
    profile = a.call(values.bind('profile'))

    @dataclass
    class Snapshot:
        name: str
        rank: Annotated[int, k.I32]
        owner: k.Struct

    snap = profile.snapshot(a, Snapshot)
    assert (snap.name, snap.rank, a.get_field(snap.owner, 'score')) == ('Kagari', 7, 40)
    with pytest.raises(TypeError):
        a.get_field(profile, 'rank', k.I64)
    assert a.get_field(profile, 'empty') is None
    with pytest.raises(k.BindError):
        a.get_field(profile, 'private_id')
    with pytest.raises(k.Unsupported):
        a.get_field(profile, 'history')
    with pytest.raises(k.KagariError):
        a.set_field(profile, 'rank', k.I32, 9)


@pytest.mark.parametrize('reload', [False, True] if FULL else [False])
def test_publish(reload):
    e = k.EngineBuilder(require_patch_support=True).build()
    name = 'reloaded' if reload else 'loaded'
    p = e.compile_source(source('v1')) if reload else e.load_bytes(artifact('v2.kbc'))
    version, saved = p.bind('version'), p.bind('saved')
    a, fixed = p.create_runtime(), p.create_runtime(fixed=True)
    if reload:
        assert a.call(saved) == 11
        p.reload_source(source('v2'))
    assert a.call(version) == 2
    assert a.call(saved) == (12 if reload else 22)
    assert p.patch_predecessor == artifact(name + '.predecessor')
    patch = artifact(name + '.patch')
    owner = k.ModuleIdentity((ARTIFACTS / 'owner').read_text())
    for bad, owners in ((patch, []), (patch, [k.ModuleIdentity(owner.package_id, ('other',))]),
                        (artifact('v2.kbc'), [owner])):
        with pytest.raises(k.KagariError):
            p.prepare_patch(bad, owners)
    peer = e.load_bytes(artifact('v2.kbc'))
    with pytest.raises(k.UpdateConflict):
        peer.publish(p.prepare_patch(patch, [owner]))
    cancelled = k.Cancel()
    cancelled.cancel()
    with pytest.raises(k.Cancelled):
        p.publish(p.prepare_patch(patch, [owner]), cancel=cancelled)
    stale, draft = [p.prepare_patch(patch, [owner]) for _ in range(2)]
    p.publish(draft)
    with pytest.raises(k.UpdateConflict):
        p.publish(stale)
    with pytest.raises(RuntimeError):
        p.publish(draft)
    assert a.call(version) == 3
    assert a.call(saved) == (13 if reload else 23)
    assert fixed.call(version) == (1 if reload else 2)


@pytest.mark.skipif(not FULL, reason='requires in-flight cancellation')
def test_gil_free_cancel(values):
    a = values.create_runtime()
    spin = values.bind('spin')
    token = k.Cancel()
    timer = threading.Timer(0.03, token.cancel)
    timer.start()
    try:
        with pytest.raises(k.Cancelled):
            a.call(spin, 10_000_000, cancel=token)
    finally:
        timer.join()
    assert a.call(values.bind('started'))
    with pytest.raises(k.Cancelled):
        a.call(spin, 10_000_000, timeout_ms=10)
