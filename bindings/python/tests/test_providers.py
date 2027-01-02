from concurrent.futures import ThreadPoolExecutor
import threading
from typing import Annotated

import kagari as k
import pytest

from conftest import FULL, artifact, program, source


def test_module_actor_data_and_lifetime(tmp_path):
    b = k.EngineBuilder()

    @b.module('game')
    class Game:
        @k.fn
        def decorate(self, data: k.ActorData, value: str) -> str:
            if data is None:
                raise ValueError('no data')
            return value + data['suffix']

    e = b.build()
    if FULL:
        e.export_declarations(tmp_path / 'decls')
        assert any((tmp_path / 'decls').iterdir())
    p = e.load_bytes(artifact('provider.kbc'))
    del e
    a = p.create_runtime(fixed=True, data={'suffix': '!'})
    greet = p.bind('greet')
    assert a.call(greet) == 'hello!'
    a.data['suffix'] = '猫'
    assert a.call(greet) == 'hello猫'
    a.data = None
    with pytest.raises(k.Trap, match='no data'):
        a.call(greet)
    a.data = {'suffix': '?'}
    assert a.call(greet) == 'hello?'


def test_no_implicit_int():
    with pytest.raises(TypeError, match='explicit'):
        @k.EngineBuilder().module('bad')
        class Bad:
            @k.fn
            def guess(self, x: int) -> k.I32:
                return x


def test_host_fields_and_methods():
    b = k.EngineBuilder()
    cancel = k.Cancel()

    def prepare(receiver, amount):
        if amount < 0:
            raise ValueError('negative hp')
        if amount == 99:
            cancel.cancel()

    @b.host('game::Actor')
    class Actor:
        hp = k.Field(k.I32, 1, prepare=prepare)

        @k.method(unique=True)
        def add(self, amount: Annotated[int, k.I32]) -> None:
            self.hp += amount

        @k.method
        def read(self) -> k.I32:
            return self.hp

    @b.host('game::Meter')
    class Meter:
        @k.method
        def read(self) -> k.I32:
            return 101

    e = b.build()
    p = program(e, 'host')
    ty = p.host_type('game::Actor')
    update, read = p.bind('update'), p.bind('read')
    a = p.create_runtime()
    obj = Actor()
    reg = a.register_host(ty, obj)
    root = a.root_host(reg)
    alias = a.call(p.bind('echo'), root)
    assert a.call(update, root, 10) == obj.hp == 12
    assert a.call(read, alias) == 12
    with pytest.raises(k.Trap, match='negative hp'):
        a.call(update, alias, -1)
    if FULL:
        with pytest.raises(k.Cancelled):
            a.call(update, alias, 99, cancel=cancel)
    assert obj.hp == 12
    with pytest.raises(k.Trap):
        p.create_runtime().root_host(reg)
    with pytest.raises(k.Trap):
        a.call(p.bind('other'), root)
    a.remove_host(reg)
    with pytest.raises(k.Trap):
        a.call(read, alias)
    with pytest.raises(k.Trap):
        a.remove_host(reg)
    assert a.call_scoped(update, ty, obj, 5) == obj.hp == 7
    with pytest.raises(k.Trap):
        a.call_scoped(p.bind('echo'), ty, obj)
    assert a.call_scoped(p.bind('other'), p.host_type('game::Meter'), Meter()) == 101
    with pytest.raises(k.Trap):
        program(e, 'host').create_runtime().register_host(ty, obj)


def test_callback_root_reentry_and_sticky_failure():
    saved = []
    cancel = k.Cancel()
    b = k.EngineBuilder(max_stack_bytes=256 * 1024)

    @b.module('game')
    class Game:
        @k.fn
        def visit(self, ctx: k.Context, hook: k.Callback[[k.I32], k.I32], n: k.I32) -> k.I32:
            saved.append((ctx, hook))
            with pytest.raises(k.BusyError):
                ctx.data.collect()
            try:
                if n < 0:
                    cancel.cancel()
                    ctx.check_cancel()
                return ctx.call_callback(hook, n)
            except k.Trap:
                return -1

    e = b.build()
    p = program(e, 'callback')
    a = p.create_runtime()
    a.data = a
    run = p.bind('run')
    assert a.call(run, 3) == 14
    ctx, hook = saved[0]
    with pytest.raises(RuntimeError, match='inactive'):
        ctx.call_callback(hook, 1)
    with pytest.raises(RuntimeError, match='inactive'):
        _ = ctx.data
    a.collect()
    assert a.call_callback(hook, 2) == 13
    with pytest.raises(k.Trap):
        p.create_runtime().call_callback(hook, 2)
    with pytest.raises(k.Trap, match='Stack|Depth|Resource'):
        a.call(run, 100_000)
    if FULL:
        with pytest.raises(k.Cancelled):
            a.call(run, -1, cancel=cancel)
    a.data = None
    a.close()
    if FULL:
        p = e.compile_source(source('callback'))
        a = p.create_runtime()
        a.data = a
        assert a.call(p.bind('run'), 0) == 11
        p.reload_source(source('callback').replace('    1\n', '    2\n').replace('10 + version()', '20 + version()'))
        assert a.call_callback(saved[-1][1], 0) == 12
        assert a.call(p.bind('run'), 0) == 22
        a.close()


def test_parallel_actors_and_busy_reentry():
    barrier = threading.Barrier(2, timeout=5)
    b = k.EngineBuilder()

    @b.module('game')
    class Game:
        @k.fn
        def decorate(self, ctx: k.Context, value: str) -> str:
            barrier.wait()
            with pytest.raises(k.BusyError):
                ctx.data.collect()
            return value

    p = b.build().load_bytes(artifact('provider.kbc'))
    greet = p.bind('greet')
    actors = [p.create_runtime() for _ in range(2)]
    with ThreadPoolExecutor(2) as pool:
        for a in actors:
            a.data = a
        jobs = [pool.submit(a.call, greet) for a in actors]
        assert [job.result(timeout=10) for job in jobs] == ['hello', 'hello']
    for a in actors:
        a.close()
