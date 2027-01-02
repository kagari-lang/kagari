import asyncio
from concurrent.futures import ThreadPoolExecutor
import threading

import kagari as k
import pytest

from conftest import program


def pending():
    requests = []
    b = k.EngineBuilder()

    @b.module('game')
    class Game:
        @k.pending_fn
        def request(self, done: k.Completer, x: k.I32) -> k.I32:
            requests.append((x, done))

        @k.pending_fn
        def translate(self, done: k.Completer, x: str) -> str:
            done.resolve(x + '猫')

    p = program(b.build(), 'async')
    return requests, p, p.create_runtime()


def test_one_shot_and_races():
    requests, p, a = pending()
    fetch = p.bind_async('fetch', params=(k.I32,), ret=k.I32)
    assert p.try_bind_async('fetch').is_async
    with pytest.raises(k.BindError):
        p.bind('fetch')
    left, right = [a.submit(fetch, x) for x in (1, 2)]
    assert not requests
    assert a.drive_ready() == k.DriveStatus.Waiting
    assert [x for x, _ in requests] == [1, 2]
    assert not left.poll()
    with pytest.raises(RuntimeError, match='pending'):
        left.take_result()
    one, two = [d for _, d in requests]
    with pytest.raises(OverflowError):
        one.resolve(1 << 33)
    wakes = []
    a.set_waker(lambda: wakes.append(1))
    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(one.resolve, [41, 41]))
    assert sorted(results) == ['Accepted', 'AlreadyCompleted']
    assert wakes == [1]
    assert a.drive_ready() == k.DriveStatus.Waiting
    assert left.poll() and left.take_result() == 42
    with pytest.raises(RuntimeError, match='consumed'):
        left.take_result()
    with pytest.raises(RuntimeError, match='consumed'):
        left.poll()
    assert two.reject('no reply') == 'Accepted'
    assert wakes == [1]
    a.set_waker(lambda: wakes.append(2))
    assert wakes == [1, 2]
    assert a.drive_ready() == k.DriveStatus.Idle
    with pytest.raises(k.Trap, match='no reply'):
        right.take_result()
    with pytest.raises(RuntimeError, match='consumed'):
        right.take_result()
    reply = a.submit(p.bind_async('reply', params=(bytes,), ret=bytes), b'hello')
    while a.drive_ready() == k.DriveStatus.Runnable:
        pass
    assert reply.take_result() == 'hello猫'.encode()


def test_task_cancellation_and_teardown():
    requests, p, a = pending()
    fetch = p.bind_async('fetch')
    task = a.submit(fetch, 3)
    assert a.drive_ready() == k.DriveStatus.Waiting
    done = requests.pop()[1]
    task.cancel()
    assert a.drive_ready() == k.DriveStatus.Idle
    assert done.cancelled and done.resolve(1) == 'Retired'
    with pytest.raises(k.Cancelled):
        task.take_result()
    task = a.submit(fetch, 4)
    assert a.drive_ready() == k.DriveStatus.Waiting
    done = requests.pop()[1]
    assert done.cancel() == 'Accepted'
    assert a.drive_ready() == k.DriveStatus.Idle
    with pytest.raises(k.Cancelled):
        task.take_result()
    with ThreadPoolExecutor(2) as pool:
        for shutdown in (False, True):
            actor = p.create_runtime()
            task = actor.submit(fetch, 1)
            assert actor.drive_ready() == k.DriveStatus.Waiting
            done = requests.pop()[1]
            barrier = threading.Barrier(2, timeout=5)

            def resolve():
                barrier.wait()
                return done.resolve(40)

            job = pool.submit(resolve)
            barrier.wait()
            if shutdown:
                actor.close()
            else:
                task.cancel()
                assert actor.drive_ready() == k.DriveStatus.Idle
                assert task.poll()
            assert job.result(timeout=5) in ('Accepted', 'Retired')
    a.submit(fetch, 2)
    assert a.drive_ready() == k.DriveStatus.Waiting
    a.close()
    assert requests.pop()[1].resolve(0) == 'Retired'


def test_asyncio_concurrent_and_timeout():
    b = k.EngineBuilder()
    started, stopped = asyncio.Event(), asyncio.Event()

    @b.module('game')
    class Service:
        @k.async_fn
        async def request(self, x: k.I32) -> k.I32:
            if x < 0:
                raise ValueError('rpc failed')
            if not x:
                started.set()
                try:
                    await asyncio.Future()
                finally:
                    stopped.set()
            await asyncio.sleep(0.01)
            return x * 2

        @k.async_fn
        async def translate(self, x: str) -> str:
            return x.upper()

    p = program(b.build(), 'async')
    fetch, reply = p.bind_async('fetch'), p.bind_async('reply')

    async def main():
        with p.create_runtime() as actor:
            async with asyncio.timeout(5):
                assert await asyncio.gather(actor.call_async(fetch, 20),
                                            actor.call_async(reply, 'hello')) == [41, 'HELLO']
                with pytest.raises(k.Trap, match='rpc failed'):
                    await actor.call_async(fetch, -1)
                with pytest.raises(TimeoutError):
                    async with asyncio.timeout(0.1):
                        await actor.call_async(fetch, 0)
                assert started.is_set()
                await stopped.wait()
                assert actor.drive_ready() == k.DriveStatus.Idle
                assert await actor.call_async(fetch, 1, timeout_ms=1000) == 3

    asyncio.run(main())
