import gc
from concurrent.futures import ThreadPoolExecutor

import kagari as k
import numpy as np
import pytest

from conftest import program


@pytest.fixture(scope='module')
def arrays(engine):
    return program(engine, 'array')


@pytest.mark.parametrize('ty,fmt', list(zip((k.I8, k.I16, k.I32, k.I64, k.U8, k.U16, k.U32, k.U64,
                                       k.F32, k.F64), 'bhiqBHIQfd')))
def test_numeric_arrays(arrays, ty, fmt):
    actor = arrays.create_runtime()
    name = ty.__name__.replace('I', 'signed').replace('U', 'unsigned').replace('F', 'float')
    root = actor.call(arrays.bind(name))
    with actor.array_view(root, ty) as v:
        assert v.readonly and v.format == fmt and v.shape == (2,)
        assert v.strides == (np.dtype(fmt).itemsize,)
        with pytest.raises(TypeError):
            v[0] = 0
    assert list(actor.array_copy(root, ty)) == ([1.5, 2.5] if fmt in 'fd' else
                                               [-1, 2] if fmt.islower() else [1, 2])


def test_release_is_not_lexical(arrays):
    actor = arrays.create_runtime()
    root = actor.run_entry().value
    update = arrays.bind('update')
    copied = actor.array_copy(root, k.I32)
    with actor.array_view(root, k.I32, writable=True) as v:
        second = memoryview(v.obj)
        escaped = np.asarray(v)[1:]
        assert not escaped.flags.owndata
    escaped[0] = 70
    second.release()
    with pytest.raises(k.BusyError):
        actor.call(update, root, root)
    with pytest.raises(k.BusyError):
        actor.close()
    with pytest.raises(k.BusyError):
        actor.array_view(root, k.I32)
    del escaped
    gc.collect()
    assert list(copied) == [-1, 2]
    assert actor.call(update, root, root) == 71
    with pytest.raises(k.Trap):
        actor.array_view(root, k.U32)
    with pytest.raises(k.Trap):
        arrays.create_runtime().array_view(root, k.I32)
    empty = actor.call(arrays.bind('empty_array'))
    view = actor.array_view(empty, k.I32)
    assert not len(view)
    with pytest.raises(k.BusyError):
        actor.collect()
    with ThreadPoolExecutor(1) as pool:
        pool.submit(view.release).result(timeout=5)
    actor.collect()
    actor.close()
